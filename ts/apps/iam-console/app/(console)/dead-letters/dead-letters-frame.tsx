// SPDX-License-Identifier: Apache-2.0
//
// The frame of /iam/dead-letters (SMA-629 spec § 6.4). CLIENT component. The page renders it for
// EVERY view that does not throw — the table, the empty list, the degraded view and a SectionError —
// keyed by `${eventType}|${parkedFrom}|${parkedTo}|${cursor}`, with the view as children. The design
// is the gateway console's ServiceAccountFrame (ts/apps/gateway-console/app/_components/service-account-frame.tsx:1-27).
//
// WHY A FRAME. React 19 resets a form before every action. A successful replay or discard removes the
// row, and the revalidated render can also replace the table with an error view. A control that held
// its own result would lose it when it unmounts. So this frame holds the ONE result region, and no
// row control holds a result.
//
// HOW AN ACTION RUNS. A row form hands its FormData to the runner, which calls the Server Action
// DIRECTLY in a transition, with `null` as the previous state (not through useActionState). It
// records the id from the FormData, so the toast can name it. A generation counter makes the newest
// submission's result win. While any action runs, EVERY Replay and Discard button is disabled.
//
// WHERE A RESULT SHOWS (SMA-1112). A replay or a discard removes its row, so its success is a toast.
// A replay error and each bulk answer show in the result region. A discard is asked in ONE confirm
// dialog, which the frame holds above the rows: a discard error shows in it, and it stays open.
//
// BULK REPLAY (SMA-661 spec § 6.1). The bulk form (bulk-replay-form.tsx) hands its FormData to the
// runner's SECOND method, runBulk. It shares the generation counter and the busy lock with `run`, and
// it reads no id. Its answer carries the replayed count, so it has its own result arm.
// DeadLetterControl stays the two row controls, so successText can never answer "Discarded" for a
// bulk submission.
//
// A REJECTED ACTION (a network drop, a server fault). The runner catches it and shows a client-built
// error. It never rethrows: a rethrow reaches (console)/error.tsx, which unmounts this frame. The
// action may still have run on the server, so the text says the result is unknown and asks for a
// reload. A later retry of the same id answers not-found only while the row is not parked: if the
// new publish failed, the relay parks the row again and a retry replays it again (§ 9). For a bulk
// replay the same text is correct, and more important: a rejected call can have replayed an unknown
// number of events (SMA-661 fact 5).
'use client';

import { createContext, use, useRef, useState, useTransition, type FormEvent, type ReactElement, type ReactNode } from 'react';
import { Button, ConfirmDialog, SubmitButton, useToast } from '@paigasus/ui';
import type { FormAction } from '@paigasus/console-core';
import type { PaigasusError } from '@paigasus/sdk/errors/types';
import { DEAD_LETTER_GONE } from '../../_components/error-copy';
import { focusCardHeading } from '../../_components/focus-card-heading';
import { FormError } from '../../_components/form-error';
import { unreachedError } from '../../_components/unreached';
import type { BulkReplayAction, BulkReplayResult } from './commands';

export type DeadLetterControl = 'replay' | 'discard';

export type DeadLetterActions = { readonly replay: FormAction; readonly discard: FormAction; readonly bulkReplay: BulkReplayAction };

type FrameResult =
  | null
  | { readonly kind: 'refused'; readonly error: PaigasusError }
  | { readonly kind: 'bulk-answer'; readonly state: BulkReplayResult }
  | { readonly kind: 'unreached'; readonly error: PaigasusError };

/** The action's promise rejected: no answer came back. The action can still have run on the server. */
export const UNREACHED_TEXT = 'No answer came back from the server, so the result is unknown. Reload the page to see the current queue.';

/** The toast after a success. A replay names its event, because the user did not confirm it. */
export function successText(control: DeadLetterControl, id: string): string {
  return control === 'replay' ? `Replayed event ${id}.` : 'Event discarded.';
}

/** SMA-661 spec § 6.7. Zero is a real and useful answer, not a failure. */
export function bulkReplayedText(replayed: number): string {
  if (replayed === 0) return 'Replayed 0 events. No parked event matched the scope.';
  return replayed === 1 ? 'Replayed 1 event.' : `Replayed ${String(replayed)} events.`;
}

/** § 6.4 (application/dead_letters.rs:215-229): a discard deletes the entry; the audit log keeps a copy. */
export function discardConfirmation(id: string): string {
  return `Discard event ${id}? IAM deletes it from the dead-letter queue, and it is not published again. The audit log keeps a copy of the event.`;
}

/** § 6.5: only a not-found answer of the two row actions gets the dead-letter sentence. */
function rowError(error: PaigasusError): ReactElement {
  return <FormError error={error} message={error.presentation === 'not-found' ? DEAD_LETTER_GONE : undefined} />;
}

function ResultMessage({ result }: { readonly result: FrameResult }): ReactElement | null {
  if (result === null) return null;
  if (result.kind === 'unreached') return <FormError error={result.error} message={UNREACHED_TEXT} />;
  // SMA-661 § 6.7: bulk replay cannot answer not-found, so DEAD_LETTER_GONE stays on the two row actions.
  if (result.kind === 'bulk-answer') return result.state.ok ? <p className="text-sm">{bulkReplayedText(result.state.replayed)}</p> : <FormError error={result.state.error} />;
  return rowError(result.error);
}

export type Runner = {
  /** True while any action of the frame runs. Every Replay, Discard and bulk-replay button is disabled then. */
  readonly busy: boolean;
  /** The id of the last replay. Its button shows the spinner while the frame is busy. */
  readonly replaying: string | null;
  replay(form: FormData): void;
  /** Opens the confirm dialog of a discard. `opener` gets the focus back when the user cancels. */
  askDiscard(id: string, opener: HTMLElement): void;
  /**
   * The bulk form's submission (SMA-661 § 6.1). It reads no id: the scope and the budget are in the
   * FormData. `onAnswer` runs when the answer is in the result region.
   */
  runBulk(form: FormData, onAnswer?: () => void): void;
};

const RunnerContext = createContext<Runner | null>(null);

/** Exported for bulk-replay-form.tsx (SMA-661 § 6.1). */
export function useRunner(): Runner {
  const runner = use(RunnerContext);
  if (runner === null) throw new Error('A dead-letter control must render inside DeadLettersFrame.');
  return runner;
}

function idOf(form: FormData): string {
  const raw = form.get('id');
  return typeof raw === 'string' ? raw.trim() : '';
}

export function DeadLettersFrame({ actions, children }: { readonly actions: DeadLetterActions; readonly children: ReactNode }): ReactElement {
  const toast = useToast();
  const [result, setResult] = useState<FrameResult>(null);
  const [busy, startWork] = useTransition();
  const generationRef = useRef(0);
  const [replaying, setReplaying] = useState<string | null>(null);
  // The discard dialog. The id stays while the dialog closes, so its text does not change.
  const [discard, setDiscard] = useState<{ readonly open: boolean; readonly id: string }>({ open: false, id: '' });
  const [discardError, setDiscardError] = useState<PaigasusError | null>(null);
  const openerRef = useRef<HTMLElement | null>(null);
  const discardedRef = useRef(false);
  const childrenRef = useRef<HTMLDivElement>(null);
  const regionRef = useRef<HTMLDivElement>(null);
  const closeDiscard = (): void => setDiscard((current) => ({ ...current, open: false }));

  const runner: Runner = {
    busy,
    replaying,
    replay(form) {
      generationRef.current += 1;
      const mine = generationRef.current;
      const id = idOf(form);
      setResult(null);
      // Outside the transition: the spinner must show while the action runs.
      setReplaying(id);
      startWork(async () => {
        try {
          const state = await actions.replay(null, form);
          if (state === null) return;
          // The toast is for each success, also for one that a later submission replaced.
          if (state.ok) toast(successText('replay', id));
          else if (generationRef.current === mine) setResult({ kind: 'refused', error: state.error });
        } catch {
          if (generationRef.current === mine) setResult({ kind: 'unreached', error: unreachedError(UNREACHED_TEXT) });
        }
      });
    },
    askDiscard(id, opener) {
      openerRef.current = opener;
      discardedRef.current = false;
      setDiscardError(null);
      setDiscard({ open: true, id });
    },
    runBulk(form, onAnswer) {
      setReplaying(null);
      generationRef.current += 1;
      const mine = generationRef.current;
      setResult(null);
      startWork(async () => {
        let answer: FrameResult = null;
        try {
          const state = await actions.bulkReplay(null, form);
          if (state !== null) answer = { kind: 'bulk-answer', state };
        } catch {
          answer = { kind: 'unreached', error: unreachedError(UNREACHED_TEXT) };
        }
        // A state update after an `await` is not part of the transition. The second `startWork` closes the
        // dialog in the commit that ends the pending state. Then "Bulk replay…" can take the focus back.
        startWork(() => {
          if (answer !== null && generationRef.current === mine) setResult(answer);
          onAnswer?.();
        });
      });
    },
  };

  function confirmDiscard(): void {
    generationRef.current += 1;
    setReplaying(null);
    const form = new FormData();
    form.set('id', discard.id);
    setResult(null);
    setDiscardError(null);
    // A state update after an `await` is not part of the transition. The second `startWork` makes the
    // refusal show in the commit that ends the pending state, so the dialog controls are enabled then.
    startWork(async () => {
      try {
        const state = await actions.discard(null, form);
        if (state?.ok === true) {
          discardedRef.current = true;
          toast(successText('discard', discard.id));
          closeDiscard();
        } else if (state !== null) startWork(() => setDiscardError(state.error));
      } catch {
        startWork(() => setDiscardError(unreachedError(UNREACHED_TEXT)));
      }
    });
  }

  return (
    <RunnerContext value={runner}>
      <div className="flex flex-col gap-4">
        {/* `aria-live`: the bulk answer comes while the confirm dialog is open. Radix then sets `aria-hidden` on the
            page, but not on an element with an explicit `aria-live`. */}
        <div ref={regionRef} tabIndex={-1} role="status" aria-live="polite" data-testid="dead-letters-result" className="flex flex-col gap-2">
          <ResultMessage result={result} />
        </div>
        <div ref={childrenRef} className="contents">
          {children}
        </div>
      </div>
      <ConfirmDialog
        open={discard.open}
        onOpenChange={(next) => (next ? undefined : closeDiscard())}
        title="Discard event"
        description={discardConfirmation(discard.id)}
        confirmLabel="Discard"
        pending={busy}
        error={discardError === null ? null : discardError.message === UNREACHED_TEXT ? <FormError error={discardError} message={UNREACHED_TEXT} /> : rowError(discardError)}
        onConfirm={confirmDiscard}
        onCloseAutoFocus={(event) => {
          event.preventDefault();
          const opener = openerRef.current;
          // After a success the row goes away. The focus goes to the heading of the list, or to the result region.
          if (!discardedRef.current && opener?.isConnected === true) {
            opener.focus();
            return;
          }
          const list = childrenRef.current?.querySelector('[role="region"]') ?? null;
          if (list === null) regionRef.current?.focus();
          else focusCardHeading(list);
        }}
      />
    </RunnerContext>
  );
}

/**
 * Replay (one step: it is the normal recovery path) and Discard (it asks in the frame's dialog). No
 * result of their own: the frame shows it. Replay renders only when `canReplay` (SMA-661 D4): the page
 * asks mayI() about ReplayOutboxDeadLetter. It defaults to true, so a caller that does not ask shows
 * Replay. Discard is a separate permission, and the console asks nothing about it.
 */
export function DeadLetterRowControls({ id, canReplay = true }: { readonly id: string; readonly canReplay?: boolean }): ReactElement {
  const runner = useRunner();

  function replay(event: FormEvent<HTMLFormElement>): void {
    event.preventDefault();
    runner.replay(new FormData(event.currentTarget));
  }

  return (
    <div data-testid={`dead-letter-controls-${id}`} className="flex flex-col gap-2">
      {canReplay ? (
        <form aria-label={`Replay event ${id}`} onSubmit={replay}>
          <input type="hidden" name="id" value={id} />
          <SubmitButton disabled={runner.busy} pending={runner.busy && runner.replaying === id}>
            Replay
          </SubmitButton>
        </form>
      ) : null}
      <Button aria-label={`Discard event ${id}`} disabled={runner.busy} onClick={(event) => runner.askDiscard(id, event.currentTarget)}>
        Discard
      </Button>
    </div>
  );
}
