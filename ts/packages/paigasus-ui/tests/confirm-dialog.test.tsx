// SPDX-License-Identifier: Apache-2.0
import { act, render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { StrictMode, useRef, useState, type ReactElement } from 'react';
import { afterEach, describe, expect, it, vi } from 'vitest';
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

/** A list owns the open state. A row button opens the dialog, which has no trigger. */
function ListHarness({ unmountOnClose = false, removeRow = false }: { readonly unmountOnClose?: boolean; readonly removeRow?: boolean }): ReactElement {
  const [open, setOpen] = useState(false);
  const [gone, setGone] = useState(false);
  const dialog = (
    <ConfirmDialog
      open={open}
      onOpenChange={setOpen}
      title="Delete key prod?"
      description="Models that use it stop."
      confirmLabel="Delete key"
      onConfirm={() => {
        setGone(removeRow);
        setOpen(false);
      }}
    />
  );
  return (
    <>
      {gone ? null : (
        <button type="button" onClick={() => setOpen(true)}>
          Delete prod
        </button>
      )}
      {unmountOnClose && !open ? null : dialog}
    </>
  );
}

type Deferred = { readonly promise: Promise<void>; readonly resolve: () => void; readonly reject: (reason: Error) => void };

function deferred(): Deferred {
  let resolve!: () => void;
  let reject!: (reason: Error) => void;
  const promise = new Promise<void>((onResolve, onReject) => {
    resolve = onResolve;
    reject = onReject;
  });
  return { promise, resolve, reject };
}

/** Collects the errors that the page reports, so that they do not fail the run. */
async function collectReportedErrors(run: () => Promise<void>): Promise<unknown[]> {
  const errors: unknown[] = [];
  const listener = (event: ErrorEvent): void => {
    event.preventDefault();
    errors.push(event.error);
  };
  window.addEventListener('error', listener);
  try {
    await run();
  } finally {
    window.removeEventListener('error', listener);
  }
  return errors;
}

/** Radix moves the focus after a close in a timer. */
async function afterTimers(): Promise<void> {
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, 10));
  });
}

async function open(): Promise<void> {
  await userEvent.click(screen.getByRole('button', { name: 'Delete' }));
}

/**
 * jsdom has no CSS animation. Radix keeps the content mounted after a close when its animation-name
 * changes. This gives the dialog content such a change, so it stays until an `animationend` event.
 */
function simulateCloseAnimation(): void {
  const computed = window.getComputedStyle.bind(window);
  vi.spyOn(window, 'getComputedStyle').mockImplementation((element, pseudo) => {
    const style = computed(element, pseudo);
    if (element.getAttribute('role') === 'alertdialog') {
      Object.defineProperty(style, 'animationName', { get: () => (element.getAttribute('data-state') === 'open' ? 'enter' : 'exit') });
    }
    return style;
  });
}

/** The caller closes the dialog after the action succeeds. */
function CloseOnSuccessHarness({ onDelete }: { readonly onDelete: () => Promise<void> }): ReactElement {
  const [open, setOpen] = useState(false);
  return (
    <ConfirmDialog
      open={open}
      onOpenChange={setOpen}
      trigger={<Button>Delete</Button>}
      title="Delete key prod?"
      description="Models that use it stop."
      confirmLabel="Delete key"
      onConfirm={async () => {
        await onDelete();
        setOpen(false);
      }}
    />
  );
}

describe('ConfirmDialog', () => {
  afterEach(() => {
    vi.restoreAllMocks();
  });

  it('opens with the focus on Cancel and has a name and a description', async () => {
    render(<Harness />);
    await open();
    const dialog = screen.getByRole('alertdialog', { name: 'Delete key prod?' });
    expect(dialog).toHaveAccessibleDescription('Models that use it stop.');
    expect(screen.getByRole('button', { name: 'Cancel' })).toHaveFocus();
    expect(screen.getByRole('button', { name: 'Delete key' })).toHaveClass('bg-destructive');
  });

  it('opens with the focus on the element that the caller names', async () => {
    render(
      <Harness initialFocus={() => document.querySelector<HTMLElement>('#reason')}>
        <input id="reason" />
      </Harness>,
    );
    await open();
    expect(screen.getByRole('textbox')).toHaveFocus();
  });

  it('opens with the focus on Cancel when the named element is absent', async () => {
    render(<Harness initialFocus={() => null} />);
    await open();
    expect(screen.getByRole('button', { name: 'Cancel' })).toHaveFocus();
  });

  it('opens with the focus on the dialog while pending, also with a named element', async () => {
    render(
      <Harness pending initialFocus={() => document.querySelector<HTMLElement>('#reason')}>
        <input id="reason" />
      </Harness>,
    );
    await open();
    await afterTimers();
    expect(screen.getByRole('alertdialog')).toHaveFocus();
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

  // jsdom has no layout. tests/e2e/external-agents.spec.ts of the agents console proves the scroll in a browser.
  it('has a maximum height and scrolls, so the title and the buttons are in reach on a short screen', async () => {
    render(<Harness />);
    await open();
    expect(screen.getByRole('alertdialog')).toHaveClass('max-h-[calc(100dvh-2rem)]', 'overflow-y-auto');
  });

  it('has no axe violations while open', async () => {
    render(<Harness />);
    await open();
    await expectNoAxeViolations();
  });

  it('moves the focus to the dialog when pending starts, and keeps it there after a refusal', async () => {
    render(<ActionHarness onRun={() => undefined} />);
    await open();
    await userEvent.click(screen.getByRole('button', { name: 'Delete key' }));
    expect(screen.getByRole('alertdialog')).toHaveFocus();
    await userEvent.setup({ pointerEventsCheck: 0 }).click(screen.getByTestId('fail'));
    // The focus trap of Radix returns the focus to the dialog.
    expect(screen.getByRole('alertdialog')).toContainElement(document.activeElement as HTMLElement);
  });

  it('keeps the focus in the dialog on Tab while pending', async () => {
    render(<ActionHarness onRun={() => undefined} />);
    await open();
    await userEvent.click(screen.getByRole('button', { name: 'Delete key' }));
    await userEvent.tab();
    expect(screen.getByRole('alertdialog')).toHaveFocus();
    await userEvent.tab({ shift: true });
    expect(screen.getByRole('alertdialog')).toHaveFocus();
  });

  it('has the focus when it opens while pending', async () => {
    render(<ConfirmDialog open pending onOpenChange={() => undefined} title="Delete key prod?" description="Models that use it stop." confirmLabel="Delete key" onConfirm={() => undefined} />);
    await afterTimers();
    expect(screen.getByRole('alertdialog')).toHaveFocus();
  });

  it.each([
    ['Escape', async () => userEvent.keyboard('{Escape}')],
    ['Cancel', async () => userEvent.click(screen.getByRole('button', { name: 'Cancel' }))],
  ])('with no trigger, returns the focus to the opener on %s', async (_name, close) => {
    render(<ListHarness />);
    await userEvent.click(screen.getByRole('button', { name: 'Delete prod' }));
    await close();
    await afterTimers();
    expect(screen.getByRole('button', { name: 'Delete prod' })).toHaveFocus();
  });

  it('returns the focus to the opener when the caller removes the dialog on close', async () => {
    render(<ListHarness unmountOnClose />);
    await userEvent.click(screen.getByRole('button', { name: 'Delete prod' }));
    await userEvent.keyboard('{Escape}');
    await afterTimers();
    expect(screen.getByRole('button', { name: 'Delete prod' })).toHaveFocus();
  });

  it('closes without an error when the opener is gone', async () => {
    render(<ListHarness removeRow />);
    await userEvent.click(screen.getByRole('button', { name: 'Delete prod' }));
    await userEvent.click(screen.getByRole('button', { name: 'Delete key' }));
    await afterTimers();
    expect(screen.queryByRole('alertdialog')).not.toBeInTheDocument();
    expect(document.body).toHaveFocus();
  });

  it('keeps the focus in the open dialog in strict mode', async () => {
    render(
      <StrictMode>
        <ListHarness />
      </StrictMode>,
    );
    await userEvent.click(screen.getByRole('button', { name: 'Delete prod' }));
    await afterTimers();
    expect(screen.getByRole('button', { name: 'Cancel' })).toHaveFocus();
    await userEvent.keyboard('{Escape}');
    await afterTimers();
    expect(screen.getByRole('button', { name: 'Delete prod' })).toHaveFocus();
  });

  it('runs the action one time on a double click when the caller sets no pending', async () => {
    const onConfirm = vi.fn();
    render(<Harness onConfirm={onConfirm} />);
    await open();
    await userEvent.dblClick(screen.getByRole('button', { name: 'Delete key' }));
    expect(onConfirm).toHaveBeenCalledTimes(1);
  });

  it('is pending while the promise of onConfirm runs, and refuses a second confirm', async () => {
    const action = deferred();
    const onConfirm = vi.fn(() => action.promise);
    render(<Harness onConfirm={onConfirm} />);
    await open();
    const confirm = screen.getByRole('button', { name: 'Delete key' });
    await userEvent.click(confirm);
    await userEvent.click(confirm);
    expect(onConfirm).toHaveBeenCalledTimes(1);
    expect(confirm).toBeDisabled();
    expect(confirm).toHaveAttribute('aria-busy', 'true');
    expect(screen.getByRole('button', { name: 'Cancel' })).toBeDisabled();
    expect(screen.getByRole('alertdialog')).toHaveFocus();
    await userEvent.keyboard('{Escape}');
    expect(screen.getByRole('alertdialog')).toBeInTheDocument();

    await act(() => Promise.resolve(action.resolve()));
    expect(confirm).toBeEnabled();
    await userEvent.click(confirm);
    expect(onConfirm).toHaveBeenCalledTimes(2);
  });

  it('refuses a second confirm that comes before the next render', async () => {
    const onConfirm = vi.fn(() => deferred().promise);
    render(<Harness onConfirm={onConfirm} />);
    await open();
    const confirm = screen.getByRole('button', { name: 'Delete key' });
    act(() => {
      confirm.click();
      confirm.click();
    });
    expect(onConfirm).toHaveBeenCalledTimes(1);
  });

  it('is not stuck after a rejected action, and reports the error', async () => {
    const action = deferred();
    render(<Harness onConfirm={() => action.promise} />);
    await open();
    const confirm = screen.getByRole('button', { name: 'Delete key' });
    await userEvent.click(confirm);
    const failure = new Error('refused');
    const errors = await collectReportedErrors(async () => {
      await act(() => Promise.resolve(action.reject(failure)));
    });
    expect(errors).toEqual([failure]);
    expect(confirm).toBeEnabled();
    expect(screen.getByRole('button', { name: 'Cancel' })).toBeEnabled();
  });

  it('is not stuck after an action that throws', async () => {
    const onConfirm = vi.fn(() => {
      throw new Error('broken');
    });
    render(<Harness onConfirm={onConfirm} />);
    await open();
    const confirm = screen.getByRole('button', { name: 'Delete key' });
    await collectReportedErrors(async () => {
      await userEvent.click(confirm);
      await userEvent.click(confirm);
    });
    expect(onConfirm).toHaveBeenCalledTimes(2);
    expect(confirm).toBeEnabled();
  });

  it('refuses a confirm while the close animation runs', async () => {
    simulateCloseAnimation();
    const action = deferred();
    const onDelete = vi.fn(() => action.promise);
    render(<CloseOnSuccessHarness onDelete={onDelete} />);
    await open();
    const confirm = screen.getByRole('button', { name: 'Delete key' });
    await userEvent.click(confirm);
    await act(() => Promise.resolve(action.resolve()));

    const dialog = screen.getByRole('alertdialog');
    expect(dialog).toHaveAttribute('data-state', 'closed');
    await userEvent.click(confirm);
    expect(onDelete).toHaveBeenCalledTimes(1);
    expect(confirm).toBeDisabled();
    expect(screen.getByRole('button', { name: 'Cancel' })).toBeDisabled();
    expect(dialog).toHaveFocus();
  });
});
