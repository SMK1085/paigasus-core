// SPDX-License-Identifier: Apache-2.0
import { render, screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { createRef } from 'react';
import { describe, expect, it } from 'vitest';
import { expectNoAxeViolations } from './axe';
import { Button } from '../src/components/button';
import { Dialog, DialogContent, DialogTitle, DialogTrigger } from '../src/components/dialog';

describe('Button', () => {
  it('is a secondary button of type "button" by default', () => {
    render(<Button>Edit</Button>);
    const button = screen.getByRole('button', { name: 'Edit' });
    expect(button).toHaveAttribute('type', 'button');
    expect(button).toHaveClass('border-input', 'self-start', 'focus-visible:ring-1');
    expect(button).not.toHaveAttribute('aria-busy');
  });

  it.each([
    ['primary', 'bg-primary'],
    ['danger', 'bg-destructive'],
  ] as const)('has the %s style', (variant, expected) => {
    render(<Button variant={variant}>Go</Button>);
    expect(screen.getByRole('button')).toHaveClass(expected);
  });

  it('keeps its name and is disabled and busy while pending', () => {
    render(<Button pending>Save</Button>);
    const button = screen.getByRole('button', { name: 'Save' });
    expect(button).toBeDisabled();
    expect(button).toHaveAttribute('aria-busy', 'true');
  });

  it('forwards the ref and works as the child of a dialog trigger', async () => {
    const ref = createRef<HTMLButtonElement>();
    render(
      <Dialog>
        <DialogTrigger asChild>
          <Button ref={ref}>Open</Button>
        </DialogTrigger>
        <DialogContent aria-describedby={undefined}>
          <DialogTitle>T</DialogTitle>
        </DialogContent>
      </Dialog>,
    );
    expect(ref.current?.tagName).toBe('BUTTON');
    await userEvent.click(screen.getByRole('button', { name: 'Open' }));
    expect(screen.getByRole('dialog', { name: 'T' })).toBeInTheDocument();
  });

  it('has no axe violations in each variant and while pending', async () => {
    render(
      <>
        <Button variant="primary">Save</Button>
        <Button variant="secondary">Edit</Button>
        <Button variant="danger">Delete</Button>
        <Button pending>Send</Button>
      </>,
    );
    await expectNoAxeViolations();
  });
});
