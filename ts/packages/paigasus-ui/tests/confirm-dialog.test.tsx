// SPDX-License-Identifier: Apache-2.0
import { render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { useRef, useState, type ReactElement } from 'react';
import { describe, expect, it, vi } from 'vitest';
import { expectNoAxeViolations } from './axe';
import { Button } from '../src/components/button';
import { ConfirmDialog, type ConfirmDialogProps } from '../src/components/confirm-dialog';

function Harness(props: Partial<ConfirmDialogProps>): ReactElement {
  const [open, setOpen] = useState(false);
  return (
    <ConfirmDialog
      open={open}
      onOpenChange={setOpen}
      trigger={<Button>Delete</Button>}
      title="Delete key prod?"
      description="Models that use it stop."
      confirmLabel="Delete key"
      onConfirm={() => undefined}
      {...props}
    />
  );
}

/** A list owns the open state and the dialog has no trigger. The row is gone after the close. */
function RowHarness(): ReactElement {
  const [open, setOpen] = useState(true);
  const headingRef = useRef<HTMLHeadingElement>(null);
  return (
    <>
      <h2 ref={headingRef} tabIndex={-1}>
        Keys
      </h2>
      <ConfirmDialog
        open={open}
        onOpenChange={setOpen}
        title="Delete key prod?"
        description="Models that use it stop."
        confirmLabel="Delete key"
        onConfirm={() => undefined}
        onCloseAutoFocus={(event) => {
          event.preventDefault();
          headingRef.current?.focus();
        }}
      />
    </>
  );
}

/** The action of the caller sets pending in the click, and then fails. */
function ActionHarness({ onRun }: { readonly onRun: () => void }): ReactElement {
  const [pending, setPending] = useState(false);
  const [failed, setFailed] = useState(false);
  return (
    <>
      <Harness
        pending={pending}
        error={failed ? <p role="alert">The server refused the delete.</p> : null}
        onConfirm={() => {
          setPending(true);
          onRun();
        }}
      />
      <button
        type="button"
        data-testid="fail"
        onClick={() => {
          setPending(false);
          setFailed(true);
        }}
      >
        Fail
      </button>
    </>
  );
}

async function open(): Promise<void> {
  await userEvent.click(screen.getByRole('button', { name: 'Delete' }));
}

describe('ConfirmDialog', () => {
  it('opens with the focus on Cancel and has a name and a description', async () => {
    render(<Harness />);
    await open();
    const dialog = screen.getByRole('alertdialog', { name: 'Delete key prod?' });
    expect(dialog).toHaveAccessibleDescription('Models that use it stop.');
    expect(screen.getByRole('button', { name: 'Cancel' })).toHaveFocus();
    expect(screen.getByRole('button', { name: 'Delete key' })).toHaveClass('bg-destructive');
  });

  it('calls onConfirm and stays open', async () => {
    const onConfirm = vi.fn();
    render(<Harness onConfirm={onConfirm} />);
    await open();
    await userEvent.click(screen.getByRole('button', { name: 'Delete key' }));
    expect(onConfirm).toHaveBeenCalledTimes(1);
    expect(screen.getByRole('alertdialog')).toBeInTheDocument();
  });

  it('runs the action one time on a double click', async () => {
    const onRun = vi.fn();
    render(<ActionHarness onRun={onRun} />);
    await open();
    await userEvent.dblClick(screen.getByRole('button', { name: 'Delete key' }));
    expect(onRun).toHaveBeenCalledTimes(1);
  });

  it('cannot close while pending', async () => {
    const onOpenChange = vi.fn();
    render(<ConfirmDialog open pending onOpenChange={onOpenChange} title="Delete key prod?" description="Models that use it stop." confirmLabel="Delete key" onConfirm={() => undefined} />);
    await userEvent.keyboard('{Escape}');
    expect(onOpenChange).not.toHaveBeenCalled();
    expect(screen.getByRole('button', { name: 'Cancel' })).toBeDisabled();
    expect(screen.getByRole('button', { name: 'Delete key' })).toBeDisabled();
    expect(screen.getByRole('button', { name: 'Delete key' })).toHaveAttribute('aria-busy', 'true');
  });

  it('closes on Escape and returns the focus to the trigger', async () => {
    render(<Harness />);
    await open();
    await userEvent.keyboard('{Escape}');
    expect(screen.queryByRole('alertdialog')).not.toBeInTheDocument();
    await waitFor(() => expect(screen.getByRole('button', { name: 'Delete' })).toHaveFocus());
  });

  it('closes on Cancel and returns the focus to the trigger', async () => {
    render(<Harness />);
    await open();
    await userEvent.click(screen.getByRole('button', { name: 'Cancel' }));
    expect(screen.queryByRole('alertdialog')).not.toBeInTheDocument();
    await waitFor(() => expect(screen.getByRole('button', { name: 'Delete' })).toHaveFocus());
  });

  it('does not close on a click outside', async () => {
    const onOpenChange = vi.fn();
    render(<ConfirmDialog open onOpenChange={onOpenChange} title="Delete key prod?" description="Models that use it stop." confirmLabel="Delete key" onConfirm={() => undefined} />);
    const overlay = document.querySelector('.bg-overlay');
    expect(overlay).not.toBeNull();
    await userEvent.click(overlay as Element);
    expect(onOpenChange).not.toHaveBeenCalled();
    expect(screen.getByRole('alertdialog')).toBeInTheDocument();
  });

  it('shows the error and the children inside the dialog, and enables the buttons again', async () => {
    render(<ActionHarness onRun={() => undefined} />);
    await open();
    await userEvent.click(screen.getByRole('button', { name: 'Delete key' }));
    expect(screen.getByRole('button', { name: 'Delete key' })).toBeDisabled();
    // The modal dialog makes the rest of the page inert, so the test reads the node by its id.
    const fail = screen.getByTestId('fail');
    await userEvent.setup({ pointerEventsCheck: 0 }).click(fail);
    expect(screen.getByRole('alertdialog')).toContainElement(screen.getByRole('alert'));
    expect(screen.getByRole('button', { name: 'Delete key' })).toBeEnabled();
    expect(screen.getByRole('button', { name: 'Cancel' })).toBeEnabled();
  });

  it('shows the children, the cancel label and the test id', () => {
    render(
      <ConfirmDialog
        open
        onOpenChange={() => undefined}
        title="Delete key prod?"
        description="Models that use it stop."
        confirmLabel="Delete key"
        cancelLabel="Keep key"
        onConfirm={() => undefined}
        data-testid="confirm-delete"
      >
        <p>Two models use this key.</p>
      </ConfirmDialog>,
    );
    const dialog = screen.getByTestId('confirm-delete');
    expect(dialog).toBe(screen.getByRole('alertdialog'));
    expect(dialog).toContainElement(screen.getByText('Two models use this key.'));
    expect(screen.getByRole('button', { name: 'Keep key' })).toHaveFocus();
  });

  it('has no destructive style with the primary tone', async () => {
    render(<Harness tone="primary" />);
    await open();
    const confirm = screen.getByRole('button', { name: 'Delete key' });
    expect(confirm).not.toHaveClass('bg-destructive');
    expect(confirm).toHaveClass('bg-primary');
  });

  it('lets onCloseAutoFocus move the focus of a dialog with no trigger', async () => {
    render(<RowHarness />);
    await userEvent.click(screen.getByRole('button', { name: 'Cancel' }));
    expect(screen.queryByRole('alertdialog')).not.toBeInTheDocument();
    await waitFor(() => expect(screen.getByRole('heading', { name: 'Keys' })).toHaveFocus());
  });

  it('gives the overlay and the content the same animation duration', async () => {
    render(<Harness />);
    await open();
    const durations = (element: Element | null): string[] => (element?.className ?? '').split(' ').filter((name) => /(?:^|:)duration-/.test(name));
    const content = durations(screen.getByRole('alertdialog'));
    expect(content).toHaveLength(1);
    expect(durations(document.querySelector('.bg-overlay'))).toEqual(content);
  });

  it('has no axe violations while open', async () => {
    render(<Harness />);
    await open();
    await expectNoAxeViolations();
  });
});
