// SPDX-License-Identifier: Apache-2.0
import { render, screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { describe, expect, it } from 'vitest';
import { expectNoAxeViolations } from './axe';
import { Dialog, DialogContent, DialogDescription, DialogTitle, DialogTrigger } from '../src/components/dialog';

function Fixture() {
  return (
    <Dialog>
      <DialogTrigger>Open</DialogTrigger>
      <DialogContent>
        <DialogTitle>Revoke key</DialogTitle>
        <DialogDescription>This cannot be undone.</DialogDescription>
      </DialogContent>
    </Dialog>
  );
}

describe('Dialog', () => {
  it('opens on trigger activation and exposes a named dialog role', async () => {
    const user = userEvent.setup();
    render(<Fixture />);
    expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
    await user.click(screen.getByRole('button', { name: 'Open' }));
    expect(screen.getByRole('dialog', { name: 'Revoke key' })).toBeInTheDocument();
  });

  // jsdom has no layout, so the test reads the classes. The margin is 1rem on each side.
  it('keeps a margin to the edges of a narrow screen, and the same largest width', async () => {
    const user = userEvent.setup();
    render(<Fixture />);
    await user.click(screen.getByRole('button', { name: 'Open' }));
    const classes = screen.getByRole('dialog').className.split(' ');
    expect(classes).toContain('w-[calc(100%-2rem)]');
    expect(classes).toContain('max-w-lg');
    expect(classes).not.toContain('w-full');
  });

  // Radix removes the overlay and the content each at the end of its OWN exit animation. If the overlay goes
  // first, a press in the gap reaches the trigger under a content that is still mounted. The dialog then
  // closes again at once, or its new overlay lies on top of the content and takes every click.
  it('gives the overlay and the content the same animation duration', async () => {
    const user = userEvent.setup();
    render(<Fixture />);
    await user.click(screen.getByRole('button', { name: 'Open' }));
    const durations = (element: Element | null): string[] => (element?.className ?? '').split(' ').filter((name) => /(?:^|:)duration-/.test(name));
    const content = durations(screen.getByRole('dialog'));
    expect(content).toHaveLength(1);
    expect(durations(document.querySelector('.bg-overlay'))).toEqual(content);
  });

  it('has no axe violations while open', async () => {
    const user = userEvent.setup();
    render(<Fixture />);
    await user.click(screen.getByRole('button', { name: 'Open' }));
    // No argument: the content is portalled onto document.body, so a container-scoped
    // assertion would check a subtree holding only the trigger.
    await expectNoAxeViolations();
  });
});
