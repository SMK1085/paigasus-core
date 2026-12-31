// SPDX-License-Identifier: Apache-2.0
// @vitest-environment jsdom
//
// The dead-letters frame (SMA-629 spec § 6.4, § 7.2). Each case renders the REAL frame and table with
// real transitions and real form submissions, then renders it AGAIN with the children that the
// revalidated page sends — the technique of manage-controls.test.tsx and the gateway console's
// service-account-section.test.tsx.
import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import type { ReactElement, ReactNode } from 'react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { ZoneProvider } from '@paigasus/app-shell';
import { SectionCard, ToastProvider } from '@paigasus/ui';
import type { ActionState } from '@paigasus/console-core';
import type { PaigasusError, Presentation } from '@paigasus/sdk/errors/types';
import { DEAD_LETTER_GONE, PRESENTATION_COPY } from '../../app/_components/error-copy';
import { SectionError } from '../../app/_components/section-error';
import { DeadLetterTable } from '../../app/(console)/dead-letters/dead-letter-table';
import { bulkReplayedText, DeadLettersFrame, discardConfirmation, UNREACHED_TEXT, useRunner, type DeadLetterActions } from '../../app/(console)/dead-letters/dead-letters-frame';
import { BulkReplayForm } from '../../app/(console)/dead-letters/bulk-replay-form';
import type { BulkReplayAction, BulkReplayState } from '../../app/(console)/dead-letters/commands';
import type { DeadLetterRow } from '../../app/(console)/dead-letters/load';
import { readAtFirstShow } from '../support/first-show';

vi.mock('next/link', () => ({
  default: ({ href, children }: { href: string; children?: ReactNode }) => <a href={href}>{children}</a>,
}));
vi.mock('next/navigation', async (importOriginal) => ({ ...(await importOriginal<typeof import('next/navigation')>()), usePathname: () => '/dead-letters' }));
// SectionError's errorTail imports requestPath from the package root, which would load the whole
// server runtime into jsdom. Only a relogin error reads it, and no case here uses one.
vi.mock('@paigasus/console-core', () => ({ requestPath: () => Promise.resolve('/iam/dead-letters') }));

afterEach(() => {
  cleanup();
});

const A = '0190a1f0-0000-7000-8000-0000000000a1';
const B = '0190a1f0-0000-7000-8000-0000000000b1';

function row(id: string, overrides: Partial<DeadLetterRow> = {}): DeadLetterRow {
  return {
    id,
    eventType: 'iam.team.created',
    aggregatePrn: 'prn:pgs:iam::0190a100-0000-7000-8000-00000000000a:team/0190a1b2-0000-7000-8000-0000000000a1',
    payload: '{"slug":"platform"}',
    schemaVersion: 1,
    attempts: 5,
    parkedAt: '2026-09-01T10:05:00.000Z',
    occurredAt: '2026-09-01T10:00:00.000Z',
    actorPrn: 'prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-0000000000e0',
    correlationId: 'corr-dead-letter-a',
    lastError: 'nats: timeout',
    ...overrides,
  };
}

const ROW_A = row(A);
const ROW_B = row(B, { actorPrn: null, correlationId: null, lastError: null });

function errorWith(presentation: Presentation): PaigasusError {
  return {
    presentation,
    domain: null,
    reason: null,
    rawReason: null,
    rawDomain: null,
    message: 'IAM text that must never show',
    correlationId: 'corr-unit-dead-letters',
    requestId: null,
    retryable: false,
    metadata: {},
    transport: { kind: 'grpc', code: 5, codeName: 'NotFound' },
  };
}

type Sig = (previous: ActionState, form: FormData) => Promise<ActionState>;

function actions(overrides: Partial<Record<'replay' | 'discard', Sig>> & { readonly bulkReplay?: BulkReplayAction } = {}) {
  return {
    replay: vi.fn<Sig>(overrides.replay ?? (() => Promise.resolve({ ok: true }))),
    discard: vi.fn<Sig>(overrides.discard ?? (() => Promise.resolve({ ok: true }))),
    bulkReplay: vi.fn<BulkReplayAction>(overrides.bulkReplay ?? (() => Promise.resolve({ ok: true, replayed: 2 }))),
  };
}

/** A stand-in for the bulk form: it hands the runner a FormData with NO id, as the real form does. */
function BulkProbe(): ReactElement {
  const runner = useRunner();
  return (
    <button
      type="button"
      onClick={() => {
        const form = new FormData();
        form.append('maxRows', '5');
        runner.runBulk(form);
      }}
    >
      Run bulk
    </button>
  );
}

function frame(children: ReactNode, a: DeadLetterActions): ReactNode {
  return (
    <ZoneProvider zone="iam" zones={{ iam: '/iam' }}>
      <ToastProvider>
        <DeadLettersFrame actions={a}>{children}</DeadLettersFrame>
      </ToastProvider>
    </ZoneProvider>
  );
}

/** Renders the children of the revalidated page, with an awaited act() (see manage-controls.test.tsx). */
async function refresh(rerender: (ui: ReactNode) => void, ui: ReactNode): Promise<void> {
  await act(() => {
    rerender(ui);
    return Promise.resolve();
  });
}

const region = (): HTMLElement => screen.getByTestId('dead-letters-result');
const toasts = (): HTMLElement => screen.getByTestId('toast-region');
const controlsOf = (id: string): HTMLElement => screen.getByTestId(`dead-letter-controls-${id}`);
const rowButtons = (): HTMLButtonElement[] => screen.getAllByRole<HTMLButtonElement>('button', { name: /^(Replay|Discard event .*)$/ });

describe('dates of a row (SMA-1112)', () => {
  it('shows the parked time and the occurred time in the shared format', () => {
    const { container } = render(frame(<DeadLetterTable rows={[row(A, { parkedAt: '2026-09-19T00:00:00.000Z', occurredAt: '2026-09-19T00:00:00.000Z' })]} pager={null} />, actions()));
    const times = [...container.querySelectorAll('time')];
    expect(times.map((time) => [time.getAttribute('dateTime'), time.textContent])).toEqual([
      ['2026-09-19T00:00:00Z', '19 Sep 2026, 00:00 UTC'],
      ['2026-09-19T00:00:00Z', '19 Sep 2026, 00:00 UTC'],
    ]);
  });
});

describe('a replay success is a toast that survives every refresh (§ 6.4, SMA-1112)', () => {
  it('keeps "Replayed event A." after the row goes, the list empties, and the table becomes an error', async () => {
    const user = userEvent.setup();
    const a = actions();
    const { rerender } = render(frame(<DeadLetterTable rows={[ROW_A, ROW_B]} pager={null} />, a));

    await user.click(within(controlsOf(A)).getByRole('button', { name: 'Replay' }));
    await within(toasts()).findByText(`Replayed event ${A}.`);
    expect(a.replay).toHaveBeenCalledTimes(1);
    expect(a.replay.mock.calls[0]?.[0]).toBeNull();
    expect(a.replay.mock.calls[0]?.[1].get('id')).toBe(A);
    expect(region().textContent).toBe('');

    await refresh(rerender, frame(<DeadLetterTable rows={[ROW_B]} pager={null} />, a));
    expect(screen.queryByTestId(`dead-letter-controls-${A}`)).toBeNull();
    expect(within(toasts()).getByText(`Replayed event ${A}.`)).toBeDefined();

    await refresh(rerender, frame(<p>No dead letters</p>, a));
    expect(within(toasts()).getByText(`Replayed event ${A}.`)).toBeDefined();

    const sectionError = await SectionError({ error: errorWith('degraded') });
    await refresh(rerender, frame(sectionError, a));
    expect(screen.getByTestId('section-error')).toBeDefined();
    expect(within(toasts()).getByText(`Replayed event ${A}.`)).toBeDefined();
  });
});

describe('the runner', () => {
  it('shows a client-built error for a rejected action and does not throw (the frame stays mounted)', async () => {
    const user = userEvent.setup();
    render(frame(<DeadLetterTable rows={[ROW_A, ROW_B]} pager={null} />, actions({ replay: () => Promise.reject(new TypeError('Failed to fetch')) })));

    await user.click(within(controlsOf(A)).getByRole('button', { name: 'Replay' }));

    expect(await within(region()).findByText(UNREACHED_TEXT)).toBeDefined();
    expect(within(region()).getByTestId('form-error').getAttribute('data-presentation')).toBe('generic');
    expect(controlsOf(B)).toBeDefined();
  });

  it('shows the NEWER submission’s result when an older one completes later', async () => {
    let finishFirst: (state: ActionState) => void = () => undefined;
    const a = actions({
      replay: (_previous, form) =>
        form.get('id') === A
          ? new Promise<ActionState>((resolve) => {
              finishFirst = resolve;
            })
          : Promise.resolve({ ok: false, error: errorWith('forbidden') }),
    });
    render(frame(<DeadLetterTable rows={[ROW_A, ROW_B]} pager={null} />, a));

    // fireEvent.submit reaches onSubmit although the buttons are disabled while A runs.
    fireEvent.submit(screen.getByRole('form', { name: `Replay event ${A}` }));
    fireEvent.submit(screen.getByRole('form', { name: `Replay event ${B}` }));
    await within(region()).findByText(PRESENTATION_COPY.forbidden.body);
    await act(async () => {
      finishFirst({ ok: true });
      await Promise.resolve();
    });

    expect(within(region()).queryByText(`Replayed event ${A}.`)).toBeNull();
    expect(within(region()).getByTestId('form-error').getAttribute('data-presentation')).toBe('forbidden');
    // Only not-found gets the dead-letter sentence (§ 6.5).
    expect(within(region()).queryByText(DEAD_LETTER_GONE)).toBeNull();
  });

  it('disables every Replay and Discard button while an action runs, and marks only the pressed Replay', async () => {
    const user = userEvent.setup();
    let finish: (state: ActionState) => void = () => undefined;
    render(
      frame(
        <DeadLetterTable rows={[ROW_A, ROW_B]} pager={null} />,
        actions({
          replay: () =>
            new Promise<ActionState>((resolve) => {
              finish = resolve;
            }),
        }),
      ),
    );

    await user.click(within(controlsOf(A)).getByRole('button', { name: 'Replay' }));

    await waitFor(() => {
      expect(rowButtons()).toHaveLength(4);
      for (const button of rowButtons()) expect(button.disabled).toBe(true);
    });
    expect(rowButtons().filter((button) => button.getAttribute('aria-busy') === 'true')).toEqual([within(controlsOf(A)).getByRole('button', { name: 'Replay' })]);
    await act(async () => {
      finish({ ok: true });
      await Promise.resolve();
    });
    await waitFor(() => {
      for (const button of rowButtons()) expect(button.disabled).toBe(false);
    });
  });
});

describe('discard', () => {
  async function askAndConfirm(user: ReturnType<typeof userEvent.setup>, id: string): Promise<HTMLElement> {
    await user.click(within(controlsOf(id)).getByRole('button', { name: `Discard event ${id}` }));
    const dialog = screen.getByRole('alertdialog');
    await user.click(within(dialog).getByRole('button', { name: 'Discard' }));
    return dialog;
  }

  it('asks first with the exact text; Cancel returns the focus to the button and calls nothing', async () => {
    const user = userEvent.setup();
    const a = actions();
    render(frame(<DeadLetterTable rows={[ROW_A, ROW_B]} pager={null} />, a));

    expect(discardConfirmation(A)).toBe(`Discard event ${A}? IAM deletes it from the dead-letter queue, and it is not published again. The audit log keeps a copy of the event.`);
    const button = within(controlsOf(A)).getByRole('button', { name: `Discard event ${A}` });
    expect(button.getAttribute('type')).toBe('button');

    await user.click(button);
    expect(screen.getByRole('alertdialog').textContent).toContain(discardConfirmation(A));
    await user.click(within(screen.getByRole('alertdialog')).getByRole('button', { name: 'Cancel' }));

    await waitFor(() => expect(screen.queryByRole('alertdialog')).toBeNull());
    expect(a.discard).not.toHaveBeenCalled();
    await waitFor(() => expect(document.activeElement).toBe(button));
  });

  it('submits the id, closes the dialog and shows the toast', async () => {
    const user = userEvent.setup();
    const a = actions();
    render(frame(<DeadLetterTable rows={[ROW_A, ROW_B]} pager={null} />, a));

    await askAndConfirm(user, A);

    await waitFor(() => expect(screen.queryByRole('alertdialog')).toBeNull());
    expect(toasts().textContent).toContain('Event discarded.');
    expect(a.discard).toHaveBeenCalledTimes(1);
    expect(a.discard.mock.calls[0]?.[1].get('id')).toBe(A);
    // No list heading in this render: the focus goes to the result region, not to the body.
    await waitFor(() => expect(document.activeElement).toBe(region()));
  });

  it('moves the focus to the heading of the card after a discard', async () => {
    const user = userEvent.setup();
    render(
      frame(
        <SectionCard title="Parked events">
          <DeadLetterTable rows={[ROW_A, ROW_B]} pager={null} />
        </SectionCard>,
        actions(),
      ),
    );

    await askAndConfirm(user, A);

    await waitFor(() => expect(document.activeElement).toBe(screen.getByRole('heading', { level: 2, name: 'Parked events' })));
  });

  it('keeps the dialog open with DEAD_LETTER_GONE and the correlation id for a not-found answer', async () => {
    const user = userEvent.setup();
    render(frame(<DeadLetterTable rows={[ROW_A]} pager={null} />, actions({ discard: () => Promise.resolve({ ok: false, error: errorWith('not-found') }) })));

    const cancelDisabledAtRefusal = readAtFirstShow('form-error', () => screen.getByRole<HTMLButtonElement>('button', { name: 'Cancel' }).disabled);
    const dialog = await askAndConfirm(user, A);

    expect(await within(dialog).findByText(DEAD_LETTER_GONE)).toBeDefined();
    expect(within(dialog).getByTestId('correlation-id').textContent).toBe('corr-unit-dead-letters');
    expect(toasts().textContent).toBe('');
    expect(cancelDisabledAtRefusal()).toBe(false);
  });

  it('shows the unknown result in the dialog when the action rejects', async () => {
    const user = userEvent.setup();
    render(frame(<DeadLetterTable rows={[ROW_A]} pager={null} />, actions({ discard: () => Promise.reject(new TypeError('Failed to fetch')) })));

    const cancelDisabledAtRefusal = readAtFirstShow('form-error', () => screen.getByRole<HTMLButtonElement>('button', { name: 'Cancel' }).disabled);
    const dialog = await askAndConfirm(user, A);

    expect(await within(dialog).findByText(UNREACHED_TEXT)).toBeDefined();
    expect(cancelDisabledAtRefusal()).toBe(false);
  });
});

describe('the table', () => {
  it('keeps the details of an event open when a refresh removes another event', async () => {
    const a = actions();
    const { rerender } = render(frame(<DeadLetterTable rows={[ROW_A, ROW_B]} pager={null} />, a));
    const detailsOfB = (): HTMLDetailsElement => screen.getByText(`Details of event ${B}`).closest('details') as HTMLDetailsElement;
    const opened = detailsOfB();
    opened.open = true;

    await refresh(rerender, frame(<DeadLetterTable rows={[{ ...ROW_B }]} pager={null} />, a));

    expect(screen.queryByText(`Details of event ${A}`)).toBeNull();
    expect(detailsOfB()).toBe(opened);
    expect(detailsOfB().open).toBe(true);
  });

  it('renders a hostile payload and last error as text, never as HTML', () => {
    const hostile = '</pre><script>alert(1)</script>';
    const { container } = render(frame(<DeadLetterTable rows={[row(A, { payload: hostile, lastError: hostile })]} pager={null} />, actions()));

    expect(container.querySelector('script')).toBeNull();
    expect(screen.getByTestId('dead-letter-payload').textContent).toBe(hostile);
    expect(screen.getByTestId('dead-letter-last-error').textContent).toBe(hostile);
  });

  it('shows "—" for IAM’s "none" and keeps IAM’s order', () => {
    render(frame(<DeadLetterTable rows={[ROW_B, ROW_A]} pager={null} />, actions()));

    const rows = screen.getAllByTestId('dead-letter-row');
    expect(rows.map((element) => element.getAttribute('data-id'))).toEqual([B, A]);
    expect(within(rows[0] as HTMLElement).getAllByText('—').length).toBeGreaterThan(0);
    expect(screen.getByText('Newest events first. With a parked-time filter set, an event with no parked time is not listed.')).toBeDefined();
  });

  it('hides Replay and keeps Discard when canReplay is false (SMA-661 D4)', () => {
    render(frame(<DeadLetterTable canReplay={false} rows={[ROW_A]} pager={null} />, actions()));

    expect(within(controlsOf(A)).queryByRole('button', { name: 'Replay' })).toBeNull();
    expect(screen.queryByRole('form', { name: `Replay event ${A}` })).toBeNull();
    expect(within(controlsOf(A)).getByRole('button', { name: /^Discard event/ })).toBeDefined();
  });
});

describe('bulk replay through the runner (SMA-661 spec § 6.1, § 6.7)', () => {
  it('words the count: plural, singular, and zero as a real answer', () => {
    expect(bulkReplayedText(8)).toBe('Replayed 8 events.');
    expect(bulkReplayedText(1)).toBe('Replayed 1 event.');
    expect(bulkReplayedText(0)).toBe('Replayed 0 events. No parked event matched the scope.');
  });

  it('shows the count, reads no id, and keeps the result across a refresh', async () => {
    const user = userEvent.setup();
    const a = actions();
    const { rerender } = render(
      frame(
        <>
          <BulkProbe />
          <DeadLetterTable rows={[ROW_A]} pager={null} />
        </>,
        a,
      ),
    );

    await user.click(screen.getByRole('button', { name: 'Run bulk' }));
    await within(region()).findByText('Replayed 2 events.');
    expect(a.bulkReplay).toHaveBeenCalledTimes(1);
    expect(a.bulkReplay.mock.calls[0]?.[0]).toBeNull();
    expect(a.bulkReplay.mock.calls[0]?.[1].get('id')).toBeNull();
    expect(a.bulkReplay.mock.calls[0]?.[1].get('maxRows')).toBe('5');
    expect(a.replay).not.toHaveBeenCalled();

    await refresh(
      rerender,
      frame(
        <>
          <BulkProbe />
          <p>No dead letters</p>
        </>,
        a,
      ),
    );
    expect(within(region()).getByText('Replayed 2 events.')).toBeDefined();
  });

  it('shows a failure as FormError, and never the dead-letter sentence', async () => {
    const user = userEvent.setup();
    render(frame(<BulkProbe />, actions({ bulkReplay: () => Promise.resolve({ ok: false, error: errorWith('not-found') }) })));

    await user.click(screen.getByRole('button', { name: 'Run bulk' }));

    expect((await within(region()).findByTestId('form-error')).getAttribute('data-presentation')).toBe('not-found');
    expect(within(region()).queryByText(DEAD_LETTER_GONE)).toBeNull();
  });

  it('shows the unreached text for a rejected bulk action', async () => {
    const user = userEvent.setup();
    render(frame(<BulkProbe />, actions({ bulkReplay: () => Promise.reject(new TypeError('Failed to fetch')) })));

    await user.click(screen.getByRole('button', { name: 'Run bulk' }));

    expect(await within(region()).findByText(UNREACHED_TEXT)).toBeDefined();
  });

  it('lets a NEWER row submission win over an older bulk submission', async () => {
    let finishBulk: (state: BulkReplayState) => void = () => undefined;
    const a = actions({
      bulkReplay: () =>
        new Promise<BulkReplayState>((resolve) => {
          finishBulk = resolve;
        }),
      replay: () => Promise.resolve({ ok: false, error: errorWith('forbidden') }),
    });
    render(
      frame(
        <>
          <BulkProbe />
          <DeadLetterTable rows={[ROW_A]} pager={null} />
        </>,
        a,
      ),
    );

    fireEvent.click(screen.getByRole('button', { name: 'Run bulk' }));
    fireEvent.submit(screen.getByRole('form', { name: `Replay event ${A}` }));
    await within(region()).findByText(PRESENTATION_COPY.forbidden.body);
    await act(async () => {
      finishBulk({ ok: true, replayed: 9 });
      await Promise.resolve();
    });

    expect(within(region()).queryByText('Replayed 9 events.')).toBeNull();
    expect(within(region()).getByTestId('form-error').getAttribute('data-presentation')).toBe('forbidden');
  });

  it('disables every row button while a bulk replay runs', async () => {
    let finish: (state: BulkReplayState) => void = () => undefined;
    render(
      frame(
        <>
          <BulkProbe />
          <DeadLetterTable rows={[ROW_A, ROW_B]} pager={null} />
        </>,
        actions({
          bulkReplay: () =>
            new Promise<BulkReplayState>((resolve) => {
              finish = resolve;
            }),
        }),
      ),
    );

    fireEvent.click(screen.getByRole('button', { name: 'Run bulk' }));

    // isPending can lag the transition's own setState, so wait for the busy state.
    await waitFor(() => {
      expect(rowButtons()).toHaveLength(4);
      for (const button of rowButtons()) expect(button.disabled).toBe(true);
    });
    await act(async () => {
      finish({ ok: true, replayed: 1 });
      await Promise.resolve();
    });
    await waitFor(() => {
      for (const button of rowButtons()) expect(button.disabled).toBe(false);
    });
  });
});

describe('the announcement of a bulk answer (SMA-1112)', () => {
  // The answer comes while the confirm dialog is open. Radix then hides the page from a screen reader,
  // except the elements with an explicit aria-live attribute.
  // The dialog gives the focus to its button when it closes. A disabled button cannot take it, so the
  // dialog must close in the commit that ends the pending state.
  it.each<[string, BulkReplayAction]>([
    ['an answer', () => Promise.resolve({ ok: true, replayed: 2 })],
    ['a refusal', () => Promise.resolve({ ok: false, error: errorWith('degraded') })],
    ['a rejected action', () => Promise.reject(new Error('network'))],
  ])('gives the focus back to "Bulk replay…" after %s', async (_label, bulkReplay) => {
    const user = userEvent.setup();
    render(frame(<BulkReplayForm scope={{ eventType: '', parkedFrom: '', parkedTo: '' }} ceiling={100} />, actions({ bulkReplay })));
    await user.type(screen.getByRole('textbox', { name: /Max rows/ }), '5');
    const trigger = screen.getByRole<HTMLButtonElement>('button', { name: 'Bulk replay…' });
    await user.click(trigger);

    // Read at the first DOM state with no dialog.
    let disabledAtClose: boolean | undefined;
    const observer = new MutationObserver(() => {
      if (screen.queryByRole('alertdialog') !== null) return;
      observer.disconnect();
      disabledAtClose = trigger.disabled;
    });
    observer.observe(document.body, { childList: true, subtree: true });

    await user.click(screen.getByRole('button', { name: 'Confirm bulk replay' }));

    await waitFor(() => {
      expect(disabledAtClose).toBeDefined();
    });
    expect(disabledAtClose).toBe(false);
    await waitFor(() => {
      expect(document.activeElement).toBe(trigger);
    });
  });

  it('keeps the result region visible to a screen reader while the confirm dialog is open', async () => {
    const user = userEvent.setup();
    render(frame(<BulkReplayForm scope={{ eventType: '', parkedFrom: '', parkedTo: '' }} ceiling={100} />, actions()));
    await user.type(screen.getByRole('textbox', { name: 'Max rows' }), '5');
    await user.click(screen.getByRole('button', { name: 'Bulk replay…' }));
    expect(screen.getByRole('alertdialog')).toBeTruthy();

    const region = screen.getByTestId('dead-letters-result');
    expect(region.getAttribute('aria-live')).toBe('polite');
    expect(region.closest('[aria-hidden="true"]')).toBeNull();
  });
});
