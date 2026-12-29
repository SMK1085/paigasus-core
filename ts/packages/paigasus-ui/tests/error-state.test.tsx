// SPDX-License-Identifier: Apache-2.0
import { render, screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { describe, expect, it, vi } from 'vitest';
import { expectNoAxeViolations } from './axe';
import { ErrorState } from '../src/components/error-state';

describe('ErrorState', () => {
  it('renders the title as a heading', () => {
    render(<ErrorState title="Could not load keys" />);
    expect(screen.getByRole('heading', { name: 'Could not load keys' })).toBeInTheDocument();
  });

  it.each([1, 2, 3] as const)('renders a heading of level %i', (level) => {
    render(<ErrorState title="Could not load" headingLevel={level} />);
    expect(screen.getByRole('heading', { level, name: 'Could not load' })).toHaveClass('text-destructive', 'text-sm', 'font-medium');
  });

  it('has level 2 by default', () => {
    render(<ErrorState title="Could not load" />);
    expect(screen.getByRole('heading', { level: 2 })).toBeInTheDocument();
  });

  it('shows the retry control as a centred primary button', () => {
    render(<ErrorState title="Could not load" retry={vi.fn()} />);
    const button = screen.getByRole('button', { name: 'Try again' });
    expect(button).toHaveAttribute('type', 'button');
    expect(button).toHaveClass('bg-primary', 'self-center', 'mt-2');
    expect(button).not.toHaveClass('self-start');
  });

  it('renders the optional description', () => {
    render(<ErrorState title="Could not load keys" description="The server did not respond." />);
    expect(screen.getByText('The server did not respond.')).toBeInTheDocument();
  });

  it('exposes the retry control by role and calls it on activation', async () => {
    const retry = vi.fn();
    const user = userEvent.setup();
    render(<ErrorState title="Could not load keys" retry={retry} />);
    await user.click(screen.getByRole('button', { name: 'Try again' }));
    expect(retry).toHaveBeenCalledTimes(1);
  });

  it('has no axe violations', async () => {
    const retry = vi.fn();
    render(<ErrorState title="Could not load keys" description="The server did not respond." retry={retry} />);
    await expectNoAxeViolations();
  });
});
