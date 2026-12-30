// SPDX-License-Identifier: Apache-2.0
//
// The parts that the key panel and the model panel share (SMA-1019 spec § 5.3). CLIENT module.
//
// ONE ACTION AT A TIME in a panel. A ref, not the pending state, refuses a second submit: two
// submits can arrive before React renders again, and the second add would answer "name exists" for
// the person's own save.
//
// HOW AN ACTION RUNS. Directly in a transition, with `null` as the previous state, as
// ./service-account-frame.tsx does. A rejected promise (a lost connection) is an unknown result.
'use client';

import { useRef, useTransition, type ReactElement } from 'react';
import type { PaigasusError } from '@paigasus/sdk/errors/types';
import { MODELS_COPY } from '../(console)/models/copy';
import type { KeyFailure, WriteFailure } from '../(console)/models/view';
import { FormError } from './form-error';

export type OneAction = {
  readonly busy: boolean;
  readonly run: (onStart: () => void, work: () => Promise<void>) => void;
  /**
   * For the refusal, inside `work`. A state update after an `await` is not part of the transition. This
   * second transition makes the refusal show in the commit that ends `busy`, so the controls are enabled then.
   */
  readonly showAtEnd: (update: () => void) => void;
};

export function useOneAction(): OneAction {
  const [busy, startWork] = useTransition();
  const runningRef = useRef(false);
  const run = (onStart: () => void, work: () => Promise<void>): void => {
    if (runningRef.current) return;
    runningRef.current = true;
    // Outside the transition, so the old messages go away when the action starts.
    onStart();
    startWork(async () => {
      try {
        await work();
      } finally {
        runningRef.current = false;
      }
    });
  };
  return { busy, run, showAtEnd: startWork };
}

/** A client-built error for a rejected action. It can have run on the server. */
function unreached(): WriteFailure {
  const error: PaigasusError = {
    presentation: 'generic',
    domain: null,
    reason: null,
    rawReason: null,
    rawDomain: null,
    message: MODELS_COPY.unknownResult,
    correlationId: null,
    requestId: null,
    retryable: null,
    metadata: {},
    transport: { kind: 'transport', cause: 'network' },
  };
  return { ok: false, error, unknownResult: true };
}

export async function runAction<S>(action: (previous: S | null, form: FormData) => Promise<S | null>, form: FormData): Promise<S | null | WriteFailure> {
  try {
    return await action(null, form);
  } catch {
    return unreached();
  }
}

/** The text that replaces the text of the reason, or undefined. */
export function messageOf(failure: KeyFailure): string | undefined {
  if (failure.unknownResult === true) return MODELS_COPY.unknownResult;
  return failure.changedElsewhere === true ? MODELS_COPY.changedElsewhere : undefined;
}

/** The input of a form that IAM's `metadata.field` names. An unknown result has no field. */
export function fieldOf<T>(failure: WriteFailure | null, fields: Readonly<Record<string, T>>): T | undefined {
  return failure === null || failure.unknownResult === true ? undefined : fields[failure.error.metadata['field'] ?? ''];
}

/** The result of the last row action. */
export type PanelResult =
  | { readonly kind: 'done'; readonly message: string }
  /** `subject` is the name of the object of the action, for a message that must name it. */
  | { readonly kind: 'failed'; readonly failure: KeyFailure; readonly subject?: string }
  | null;

export function ResultMessage({ result }: { readonly result: PanelResult }): ReactElement | null {
  if (result === null) return null;
  if (result.kind === 'done') {
    return (
      <p role="status" className="text-sm">
        {result.message}
      </p>
    );
  }
  const { failure } = result;
  const models = failure.error.metadata['models'];
  const detail = models === undefined ? undefined : MODELS_COPY.usedByModels(result.subject, models.split(',').join(', '));
  return <FormError error={failure.error} message={messageOf(failure)} detail={detail} />;
}
