// SPDX-License-Identifier: Apache-2.0
import { act, render, renderHook, screen, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { useActionState, useState, type ReactElement, type ReactNode } from 'react';
import { createRoot } from 'react-dom/client';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { expectNoAxeViolations } from './axe';
import { Dialog, DialogContent, DialogDescription, DialogTitle, DialogTrigger } from '../src/components/dialog';
import { ToastProvider, useToast, useToastAction } from '../src/components/toast';

function Send({ text }: { readonly text: string }): ReactElement {
  const toast = useToast();
  return (
    <button
      type="button"
      onClick={() => {
        toast(text);
      }}
    >
      send {text}
    </button>
  );
}

function wrapper({ children }: { readonly children: ReactNode }): ReactElement {
  return <ToastProvider>{children}</ToastProvider>;
}

// Testing Library advances fake timers only when a `jest` global exists. Without the stub, a
// user-event call never resolves.
function setupWithFakeTimers(): ReturnType<typeof userEvent.setup> {
  vi.useFakeTimers();
  vi.stubGlobal('jest', { advanceTimersByTime: (ms: number) => vi.advanceTimersByTime(ms) });
  return userEvent.setup({ advanceTimers: (ms) => vi.advanceTimersByTime(ms) });
}

function renderSenders(...texts: readonly string[]): ReturnType<typeof render> {
  return render(
    <ToastProvider>
      {texts.map((text) => (
        <Send key={text} text={text} />
      ))}
    </ToastProvider>,
  );
}

function advance(ms: number): void {
  act(() => {
    vi.advanceTimersByTime(ms);
  });
}

function toastRegion(): HTMLElement {
  return screen.getByTestId('toast-region');
}

afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

describe('ToastProvider', () => {
  it('has an empty live region before the first toast', () => {
    render(<ToastProvider>page</ToastProvider>);
    const region = toastRegion();
    expect(region).toHaveAttribute('aria-live', 'polite');
    expect(region).not.toHaveAttribute('role', 'status');
    expect(region).toBeEmptyDOMElement();
  });

  // The dialogs are on z-50.
  it('puts the region above the dialogs', () => {
    render(<ToastProvider>page</ToastProvider>);
    expect(toastRegion().className.split(' ')).toContain('z-60');
  });

  it('throws without a provider', () => {
    vi.spyOn(console, 'error').mockImplementation(() => undefined);
    expect(() => render(<Send text="a" />)).toThrow(/ToastProvider/);
  });

  it('keeps one function identity', () => {
    const { result, rerender } = renderHook(() => useToast(), { wrapper });
    const first = result.current;
    act(() => {
      first('a');
    });
    rerender();
    expect(result.current).toBe(first);
  });

  it('shows a toast and removes it after 8 seconds', async () => {
    const user = setupWithFakeTimers();
    renderSenders('a');
    await user.click(screen.getByRole('button', { name: 'send a' }));
    expect(toastRegion()).toHaveTextContent('a');
    advance(7_999);
    expect(toastRegion()).toHaveTextContent('a');
    advance(1);
    expect(toastRegion()).toBeEmptyDOMElement();
  });

  it('shows three toasts at most and drops the oldest', async () => {
    const user = userEvent.setup();
    renderSenders('a', 'b', 'c', 'd');
    for (const text of ['a', 'b', 'c', 'd']) {
      await user.click(screen.getByRole('button', { name: `send ${text}` }));
    }
    expect(screen.getByText('b')).toBeInTheDocument();
    expect(screen.getByText('c')).toBeInTheDocument();
    expect(screen.getByText('d')).toBeInTheDocument();
    expect(screen.queryByText('a')).toBeNull();
  });

  it('stops the time while the pointer is on a toast', async () => {
    const user = setupWithFakeTimers();
    renderSenders('a');
    await user.click(screen.getByRole('button', { name: 'send a' }));
    advance(3_000);
    await user.hover(screen.getByText('a'));
    advance(60_000);
    expect(screen.getByText('a')).toBeInTheDocument();
    await user.unhover(screen.getByText('a'));
    advance(4_999);
    expect(screen.getByText('a')).toBeInTheDocument();
    advance(1);
    expect(screen.queryByText('a')).toBeNull();
  });

  it('stops the time while the focus is on a toast', async () => {
    const user = setupWithFakeTimers();
    renderSenders('a');
    await user.click(screen.getByRole('button', { name: 'send a' }));
    const dismiss = screen.getByRole('button', { name: 'Dismiss' });
    act(() => {
      dismiss.focus();
    });
    advance(60_000);
    expect(screen.getByText('a')).toBeInTheDocument();
    act(() => {
      dismiss.blur();
    });
    advance(8_000);
    expect(screen.queryByText('a')).toBeNull();
  });

  it('removes only its own toast with "Dismiss", and a new toast does not move the focus', async () => {
    const user = userEvent.setup();
    renderSenders('a', 'b');
    await user.click(screen.getByRole('button', { name: 'send a' }));
    expect(document.activeElement).toBe(screen.getByRole('button', { name: 'send a' }));
    await user.click(screen.getByRole('button', { name: 'send b' }));
    expect(document.activeElement).toBe(screen.getByRole('button', { name: 'send b' }));
    const [dismissA] = screen.getAllByRole('button', { name: 'Dismiss' });
    await user.click(dismissA as HTMLElement);
    expect(screen.queryByText('a')).toBeNull();
    expect(screen.getByText('b')).toBeInTheDocument();
  });

  it('shows the same text two times as two toasts', async () => {
    const user = userEvent.setup();
    renderSenders('a');
    await user.click(screen.getByRole('button', { name: 'send a' }));
    await user.click(screen.getByRole('button', { name: 'send a' }));
    expect(screen.getAllByText('a')).toHaveLength(2);
  });

  it('clears its timers when it unmounts', async () => {
    const user = setupWithFakeTimers();
    const view = renderSenders('a');
    await user.click(screen.getByRole('button', { name: 'send a' }));
    view.unmount();
    expect(vi.getTimerCount()).toBe(0);
  });

  it('keeps the region out of the aria-hidden of an open dialog', async () => {
    const user = userEvent.setup();
    render(
      <ToastProvider>
        <Dialog>
          <DialogTrigger>Open</DialogTrigger>
          <DialogContent>
            <DialogTitle>Title</DialogTitle>
            <DialogDescription>Text.</DialogDescription>
            <Send text="a" />
          </DialogContent>
        </Dialog>
      </ToastProvider>,
    );
    const region = toastRegion();
    await user.click(screen.getByRole('button', { name: 'Open' }));
    // The dialog did hide the page behind it.
    expect(document.querySelector('[aria-hidden="true"]')).not.toBeNull();
    expect(region.closest('[aria-hidden="true"]')).toBeNull();
    await user.click(screen.getByRole('button', { name: 'send a' }));
    expect(region).toHaveTextContent('a');
  });

  it('has no axe violations with one toast', async () => {
    const user = userEvent.setup();
    renderSenders('a');
    await user.click(screen.getByRole('button', { name: 'send a' }));
    await expectNoAxeViolations();
  });
});

// The Next app router hydrates `document`. React then listens on the same node as Radix, and a React
// `stopPropagation` does not stop Radix. A `div` root, which Testing Library uses, hides that. These
// tests thus render the React root on `document`.
describe('ToastProvider under a document root, with an open dialog', () => {
  async function withOpenDialog(modal: boolean, run: (onOpenChange: ReturnType<typeof vi.fn>) => Promise<void>): Promise<void> {
    const onOpenChange = vi.fn();
    // React marks a node on which it listens, and does not add its listeners a second time. Each
    // earlier `div` root in this file marked `document` too (only for `selectionchange`). With the
    // mark, a root on `document` gets no listeners, and no `onClick` outside a portal runs.
    for (const key of Object.keys(document)) {
      if (key.startsWith('_reactListening')) Reflect.deleteProperty(document, key);
    }
    const root = createRoot(document);
    try {
      await act(async () => {
        root.render(
          <html lang="en">
            <head />
            <body>
              <ToastProvider>
                <Dialog defaultOpen modal={modal} onOpenChange={onOpenChange}>
                  <DialogContent>
                    <DialogTitle>Title</DialogTitle>
                    <DialogDescription>Text.</DialogDescription>
                    <Send text="a" />
                  </DialogContent>
                </Dialog>
              </ToastProvider>
            </body>
          </html>,
        );
        await nextTask();
      });
      await run(onOpenChange);
    } finally {
      act(() => {
        root.unmount();
      });
    }
  }

  // Radix adds its `pointerdown` listener, and reports some events, in a later task.
  async function nextTask(): Promise<void> {
    await new Promise((resolve) => setTimeout(resolve, 0));
  }

  async function press(element: Element): Promise<void> {
    // jsdom loads no CSS, so it does not see `pointer-events-auto` on the toast.
    await userEvent.setup({ pointerEventsCheck: 0 }).click(element);
    await act(nextTask);
  }

  // The control for the two tests below: with this setup, Radix does see a press outside.
  it('closes the dialog on a press outside the dialog and the toasts', async () => {
    await withOpenDialog(true, async (onOpenChange) => {
      await press(document.body);
      expect(onOpenChange).toHaveBeenCalledWith(false);
    });
  });

  it.each([
    ['modal', true],
    ['non-modal', false],
  ])('keeps a %s dialog open when the user presses a toast and "Dismiss"', async (_name, modal) => {
    await withOpenDialog(modal, async (onOpenChange) => {
      await press(screen.getByRole('button', { name: 'send a' }));
      await press(within(toastRegion()).getByText('a'));
      expect(onOpenChange).not.toHaveBeenCalled();
      await press(within(toastRegion()).getByText('Dismiss'));
      expect(onOpenChange).not.toHaveBeenCalled();
      expect(screen.getByRole('dialog')).toBeInTheDocument();
      expect(toastRegion()).toBeEmptyDOMElement();
    });
  });

  // A non-modal Radix layer closes when the focus goes outside it.
  it('keeps a non-modal dialog open when the keyboard uses "Dismiss"', async () => {
    await withOpenDialog(false, async (onOpenChange) => {
      await press(screen.getByRole('button', { name: 'send a' }));
      const dismiss = within(toastRegion()).getByText('Dismiss');
      await act(async () => {
        dismiss.focus();
        await nextTask();
      });
      expect(document.activeElement).toBe(dismiss);
      expect(onOpenChange).not.toHaveBeenCalled();
      await act(async () => {
        await userEvent.setup().keyboard('{Enter}');
        await nextTask();
      });
      expect(onOpenChange).not.toHaveBeenCalled();
      expect(toastRegion()).toBeEmptyDOMElement();
    });
  });
});

type Result = { readonly message: string | null };

const messageOf = (result: Result): string | null => result.message;

function RemoveForm({ message, onRemoved }: { readonly message: string | null; readonly onRemoved: () => void }): ReactElement {
  const action = useToastAction<Result>(async () => {
    await Promise.resolve();
    onRemoved();
    return { message };
  }, messageOf);
  const [, formAction] = useActionState(action, { message: null });
  return (
    <form action={formAction}>
      <button type="submit">Remove</button>
    </form>
  );
}

function Parent(): ReactElement {
  const [present, setPresent] = useState(true);
  return present ? (
    <RemoveForm
      message="Removed."
      onRemoved={() => {
        setPresent(false);
      }}
    />
  ) : (
    <p>gone</p>
  );
}

describe('useToastAction', () => {
  it('shows the toast when the action removes its own form', async () => {
    const user = userEvent.setup();
    render(
      <ToastProvider>
        <Parent />
      </ToastProvider>,
    );
    await user.click(screen.getByRole('button', { name: 'Remove' }));
    expect(await screen.findByText('gone')).toBeInTheDocument();
    expect(screen.queryByRole('button', { name: 'Remove' })).toBeNull();
    expect(toastRegion()).toHaveTextContent('Removed.');
  });

  it('shows no toast when messageOf returns null, and returns the result', async () => {
    const result: Result = { message: null };
    const { result: hook } = renderHook(() => useToastAction<Result>(() => Promise.resolve(result), messageOf), { wrapper });
    let returned: Result | undefined;
    await act(async () => {
      returned = await hook.current({ message: null }, new FormData());
    });
    expect(returned).toBe(result);
    expect(toastRegion()).toBeEmptyDOMElement();
  });

  it('passes a rejection through, with no toast', async () => {
    const failure = new Error('no');
    const { result } = renderHook(() => useToastAction<Result>(() => Promise.reject(failure), messageOf), { wrapper });
    await act(async () => {
      await expect(result.current({ message: null }, new FormData())).rejects.toBe(failure);
    });
    expect(toastRegion()).toBeEmptyDOMElement();
  });
});
