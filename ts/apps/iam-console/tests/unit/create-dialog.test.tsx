// SPDX-License-Identifier: Apache-2.0
// @vitest-environment jsdom
//
// The "Create team" and "Create project" dialog (SMA-1097). A success closes the dialog. A refused action
// keeps the dialog open and shows the error.
import type { ReactElement } from 'react';
import { cleanup, render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { ZoneProvider } from '@paigasus/app-shell';
import { ToastProvider } from '@paigasus/ui';
import type { ActionState } from '@paigasus/console-core';
import { CreateDialog } from '../../app/_components/create-dialog';
import { readAtFirstShow } from '../support/first-show';

vi.mock('next/navigation', async (importOriginal) => ({ ...(await importOriginal<typeof import('next/navigation')>()), usePathname: () => '/orgs' }));

function zoned(child: ReactElement): ReactElement {
  return (
    <ZoneProvider zone="iam" zones={{ iam: '/iam' }}>
      <ToastProvider>{child}</ToastProvider>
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

function view(action: ReturnType<typeof stubAction>): void {
  render(zoned(<CreateDialog label="Create team" testId="create-team" formTitle="Create team" createdMessage="Team created." action={action} hidden={{ orgPrn: 'prn:x' }} />));
}

async function openAndSubmit(user: ReturnType<typeof userEvent.setup>): Promise<void> {
  await user.click(screen.getByRole('button', { name: 'Create team' }));
  await user.type(screen.getByLabelText('Slug'), 'core');
  await user.type(screen.getByLabelText('Name'), 'Core');
  await user.click(screen.getByRole('button', { name: 'Create' }));
}

describe('CreateDialog', () => {
  it('shows the form only after the click, in a dialog with the same name', async () => {
    const user = userEvent.setup();
    view(stubAction({ ok: true }));
    expect(screen.queryByRole('form')).toBeNull();

    await user.click(screen.getByRole('button', { name: 'Create team' }));

    expect(screen.getByRole('dialog', { name: 'Create team' })).toBeTruthy();
    expect(screen.getByRole('form', { name: 'Create team' })).toBeTruthy();
  });

  it('closes on a success, and sends the hidden field with the slug and the name', async () => {
    const action = stubAction({ ok: true });
    const user = userEvent.setup();
    view(action);

    await openAndSubmit(user);

    await waitFor(() => {
      expect(screen.queryByRole('dialog')).toBeNull();
    });
    expect(action).toHaveBeenCalledTimes(1);
    const form = action.mock.calls[0]?.[1];
    expect([form?.get('orgPrn'), form?.get('slug'), form?.get('name')]).toEqual(['prn:x', 'core', 'Core']);
  });

  it('stays open and shows the error for a refused action', async () => {
    const refused = { ok: false, error: { presentation: 'invalid-input', message: 'No', correlationId: null, metadata: {}, transport: { kind: 'http', status: 400 } } } as unknown as ActionState;
    const user = userEvent.setup();
    view(stubAction(refused));

    await openAndSubmit(user);

    const alert = await screen.findByRole('alert');
    expect(alert.getAttribute('data-presentation')).toBe('invalid-input');
    expect(screen.getByRole('dialog', { name: 'Create team' })).toBeTruthy();
  });

  it('cannot be closed while the action is pending, so a refusal is not lost', async () => {
    const refused = { ok: false, error: { presentation: 'invalid-input', message: 'No', correlationId: null, metadata: {}, transport: { kind: 'http', status: 400 } } } as unknown as ActionState;
    let answer: (state: ActionState) => void = () => {};
    const action = vi.fn<(previous: ActionState, form: FormData) => Promise<ActionState>>(
      () =>
        new Promise<ActionState>((resolve) => {
          answer = resolve;
        }),
    );
    const user = userEvent.setup();
    view(action);

    await openAndSubmit(user);
    const close = () => screen.getByRole('button', { name: 'Close' });
    await waitFor(() => {
      expect(close().hasAttribute('disabled')).toBe(true);
    });
    await user.keyboard('{Escape}');
    expect(screen.getByRole('dialog', { name: 'Create team' })).toBeTruthy();

    // The first DOM state that shows the refusal must already let the user close the dialog.
    const closeDisabledAtRefusal = readAtFirstShow('form-error', () => close().hasAttribute('disabled'));
    answer(refused);
    expect(await screen.findByRole('alert')).toBeTruthy();
    expect(closeDisabledAtRefusal()).toBe(false);
    await user.keyboard('{Escape}');
    await waitFor(() => {
      expect(screen.queryByRole('dialog')).toBeNull();
    });
  });

  it('shows the toast after a success, and no toast before it', async () => {
    const user = userEvent.setup();
    view(stubAction({ ok: true }));
    expect(screen.getByTestId('toast-region').textContent).toBe('');

    await openAndSubmit(user);

    await waitFor(() => {
      expect(screen.queryByRole('dialog')).toBeNull();
    });
    expect(screen.getByTestId('toast-region').textContent).toContain('Team created.');
  });

  it('keeps the typed values when IAM refuses them', async () => {
    const refused = { ok: false, error: { presentation: 'conflict', message: 'No', correlationId: null, metadata: {}, transport: { kind: 'http', status: 409 } } } as unknown as ActionState;
    const user = userEvent.setup();
    view(stubAction(refused));

    await openAndSubmit(user);

    expect(await screen.findByRole('alert')).toBeTruthy();
    expect(screen.getByLabelText<HTMLInputElement>('Slug').value).toBe('core');
    expect(screen.getByLabelText<HTMLInputElement>('Name').value).toBe('Core');
    expect(screen.getByTestId('toast-region').textContent).toBe('');
  });

  it('starts empty when the dialog opens again after a success', async () => {
    const user = userEvent.setup();
    view(stubAction({ ok: true }));
    await openAndSubmit(user);
    await waitFor(() => {
      expect(screen.queryByRole('dialog')).toBeNull();
    });

    await user.click(screen.getByRole('button', { name: 'Create team' }));

    expect(screen.getByLabelText<HTMLInputElement>('Slug').value).toBe('');
    expect(screen.getByLabelText<HTMLInputElement>('Name').value).toBe('');
  });
});
