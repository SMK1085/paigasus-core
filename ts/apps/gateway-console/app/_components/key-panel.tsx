// SPDX-License-Identifier: Apache-2.0
//
// The vendor keys of a person who can change them (SMA-1019 spec § 5.2, § 5.3): "Add a key", and
// "Replace key", "Disable" or "Enable" and "Delete" on each row. CLIENT component. The block renders
// it only when the view says canManage. Each control exists only after hydration.
//
// ONE ACTION AT A TIME. A ref, not the pending state, refuses a second submit: two submits can
// arrive before React renders again, and the second add would answer "name exists" for the person's
// own save. A row result goes to one result region, because a row can go away with its action.
//
// HOW AN ACTION RUNS. Directly in a transition, with `null` as the previous state, as
// ./service-account-frame.tsx does. A rejected promise (a lost connection) is an unknown result.
'use client';

import { useRef, useState, useTransition, type ReactElement } from 'react';
import { PRIMARY_BUTTON_CLASS, SECONDARY_BUTTON_CLASS, useHydrated } from '@paigasus/ui';
import type { PaigasusError } from '@paigasus/sdk/errors/types';
import { MODELS_COPY } from '../(console)/models/copy';
import type { KeyChangeState, KeyFailure, KeyRow, KeySaveState } from '../(console)/models/view';
import { ConfirmButton } from './confirm-button';
import { FormError } from './form-error';
import { KeyForm } from './key-form';
import { KeysSection } from './model-sections';

type SaveAction = (previous: KeySaveState, form: FormData) => Promise<KeySaveState>;
type ChangeAction = (previous: KeyChangeState, form: FormData) => Promise<KeyChangeState>;

export type KeyActions = { readonly add: SaveAction; readonly replace: SaveAction; readonly setState: ChangeAction; readonly remove: ChangeAction };

/** The open form. A replace keeps the row as it was when the form opened. */
type OpenForm = { readonly target: KeyRow | null; readonly failure: KeyFailure | null } | null;

type Result = { readonly kind: 'done'; readonly message: string } | { readonly kind: 'failed'; readonly failure: KeyFailure } | null;

/** A client-built error for a rejected action. It can have run on the server. */
function unreached(): KeyFailure {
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

/** The text that replaces the text of the reason, or undefined. */
function messageOf(failure: KeyFailure): string | undefined {
  if (failure.unknownResult === true) return MODELS_COPY.unknownResult;
  return failure.changedElsewhere === true ? MODELS_COPY.changedElsewhere : undefined;
}

function ResultMessage({ result }: { readonly result: Result }): ReactElement | null {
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
  return (
    <>
      <FormError error={failure.error} message={messageOf(failure)} />
      {models === undefined ? null : <p className="text-destructive text-sm break-all">{MODELS_COPY.usedByModels(models.split(',').join(', '))}</p>}
    </>
  );
}

export function KeyPanel({
  scopePrn,
  rows,
  showUsedBy,
  actions,
}: {
  readonly scopePrn: string;
  readonly rows: readonly KeyRow[];
  readonly showUsedBy: boolean;
  readonly actions: KeyActions;
}): ReactElement {
  const hydrated = useHydrated();
  const [open, setOpen] = useState<OpenForm>(null);
  const [result, setResult] = useState<Result>(null);
  const [busy, startWork] = useTransition();
  const runningRef = useRef(false);

  function run(work: () => Promise<void>): void {
    if (runningRef.current) return;
    runningRef.current = true;
    // Outside the transition, so the old messages go away when the action starts.
    setResult(null);
    setOpen((current) => (current === null ? null : { ...current, failure: null }));
    startWork(async () => {
      try {
        await work();
      } finally {
        runningRef.current = false;
      }
    });
  }

  function save(target: KeyRow | null, form: FormData): void {
    run(async () => {
      let state: KeySaveState;
      try {
        state = await (target === null ? actions.add : actions.replace)(null, form);
      } catch {
        state = unreached();
      }
      if (state === null) return;
      if (state.ok) {
        setOpen(null);
        setResult({ kind: 'done', message: MODELS_COPY.keySaved });
      } else setOpen({ target, failure: state });
    });
  }

  function change(action: ChangeAction, message: string, form: FormData): void {
    run(async () => {
      let state: KeyChangeState;
      try {
        state = await action(null, form);
      } catch {
        state = unreached();
      }
      if (state === null) return;
      setResult(state.ok ? { kind: 'done', message } : { kind: 'failed', failure: state });
    });
  }

  const show = (target: KeyRow | null): void => {
    setResult(null);
    setOpen({ target, failure: null });
  };

  const controls = (row: KeyRow): ReactElement => (
    <div className="flex flex-wrap items-start gap-2 pt-1">
      <button type="button" disabled={busy} className={SECONDARY_BUTTON_CLASS} onClick={() => show(row)}>
        {MODELS_COPY.replaceKey}
      </button>
      <button
        type="button"
        disabled={busy}
        className={SECONDARY_BUTTON_CLASS}
        onClick={() => {
          const form = new FormData();
          form.set('scopePrn', scopePrn);
          form.set('keyId', row.id);
          form.set('state', row.active ? 'disabled' : 'active');
          change(actions.setState, row.active ? MODELS_COPY.keyDisabled : MODELS_COPY.keyEnabled, form);
        }}
      >
        {row.active ? MODELS_COPY.disableKey : MODELS_COPY.enableKey}
      </button>
      <ConfirmButton
        testId="delete-model-key"
        label={MODELS_COPY.deleteKey}
        confirmLabel={MODELS_COPY.confirmDeleteKey}
        confirmation={MODELS_COPY.deleteKeyQuestion(row.name)}
        hidden={{ scopePrn, keyId: row.id, name: row.name }}
        disabled={busy}
        onConfirm={(form) => {
          change(actions.remove, MODELS_COPY.keyDeleted, form);
        }}
      />
    </div>
  );

  return (
    <div className="flex flex-col gap-3">
      {hydrated && open === null ? (
        <button type="button" disabled={busy} className={`${PRIMARY_BUTTON_CLASS} self-start`} onClick={() => show(null)}>
          {MODELS_COPY.addKey}
        </button>
      ) : null}
      {open === null ? null : (
        <KeyForm
          key={open.target?.id ?? 'new'}
          scopePrn={scopePrn}
          target={open.target}
          busy={busy}
          failure={open.failure}
          onSubmit={(form) => {
            save(open.target, form);
          }}
          onCancel={() => {
            setOpen(null);
          }}
        />
      )}
      <div data-testid="key-result" className="flex flex-col gap-2">
        <ResultMessage result={result} />
      </div>
      <KeysSection rows={rows} showUsedBy={showUsedBy} {...(hydrated && { controls })} />
    </div>
  );
}
