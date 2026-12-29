// SPDX-License-Identifier: Apache-2.0
import { act, render, screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { describe, expect, it } from 'vitest';
import { SubmitButton } from '../src/components/submit-button';

describe('SubmitButton', () => {
  it('is busy while the action of its form runs', async () => {
    let finish = (): void => undefined;
    const action = (): Promise<void> =>
      new Promise((resolve) => {
        finish = resolve;
      });
    render(
      <form action={action}>
        <SubmitButton>Save</SubmitButton>
      </form>,
    );
    await userEvent.click(screen.getByRole('button', { name: 'Save' }));
    expect(screen.getByRole('button', { name: 'Save' })).toBeDisabled();
    await act(() => {
      finish();
      return Promise.resolve();
    });
    expect(screen.getByRole('button', { name: 'Save' })).toBeEnabled();
  });

  it('uses the pending prop outside a form', () => {
    render(<SubmitButton pending>Save</SubmitButton>);
    expect(screen.getByRole('button')).toHaveAttribute('aria-busy', 'true');
  });

  it('is a primary submit button by default', () => {
    render(<SubmitButton>Save</SubmitButton>);
    const button = screen.getByRole('button', { name: 'Save' });
    expect(button).toHaveAttribute('type', 'submit');
    expect(button).toHaveClass('bg-primary');
    expect(button).toBeEnabled();
    expect(button).not.toHaveAttribute('aria-busy');
  });
});
