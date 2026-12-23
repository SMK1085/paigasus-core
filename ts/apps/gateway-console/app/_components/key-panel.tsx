// SPDX-License-Identifier: Apache-2.0
//
// The vendor keys of a person who can change them (SMA-1019 spec § 5.2, § 5.3): "Add a key", and
// "Test", "Replace key", "Disable" or "Enable" and "Delete" on each row. CLIENT component. The block renders
// it only when the view says canManage. Each control exists only after hydration.
//
// ONE ACTION AT A TIME, run as ./panel-action.tsx says. A row result goes to one result region,
// because a row can go away with its action.
//
// THE KEY TEST is not one of these actions, and no Server Action: Next runs the actions of a tab one
// at a time, and a test can take 25 s. It goes to a route (../(console)/models/key-test-request.ts).
// It has its own state for each key and takes no lock: "Saved." stays next to its result, and the
// other controls stay usable. Each start and each change of a key gives the key a new number, and
// only the answer of the last number is kept. A result of an older generation of the key, or of a
// disabled key, is not shown. Leaving the page aborts the calls, and a save that ends after that
// starts no test.
'use client';

import { useEffect, useRef, useState, type ReactElement } from 'react';
import { PRIMARY_BUTTON_CLASS, SECONDARY_BUTTON_CLASS, useHydrated } from '@paigasus/ui';
import { MODELS_COPY } from '../(console)/models/copy';
import { KEY_TEST_COPY, keyTestErrorMessage, type KeyTestState } from '../(console)/models/key-test';
import { requestKeyTest } from '../(console)/models/key-test-request';
import type { KeyChangeState, KeyFailure, KeyRow, KeySaveState } from '../(console)/models/view';
import { ConfirmButton } from './confirm-button';
import { FormError } from './form-error';
import { KeyForm } from './key-form';
import { KeysSection } from './model-sections';
import { ResultMessage, runAction, useOneAction, type PanelResult } from './panel-action';

type SaveAction = (previous: KeySaveState, form: FormData) => Promise<KeySaveState>;
type ChangeAction = (previous: KeyChangeState, form: FormData) => Promise<KeyChangeState>;

export type KeyActions = { readonly add: SaveAction; readonly replace: SaveAction; readonly setState: ChangeAction; readonly remove: ChangeAction };

/** The test of one key: it runs, or it has an answer. */
type KeyTest = 'running' | Exclude<KeyTestState, null>;

/** The open form. A replace keeps the row as it was when the form opened. */
type OpenForm = { readonly target: KeyRow | null; readonly failure: KeyFailure | null } | null;

function TestMessage({ test }: { readonly test: KeyTest | undefined }): ReactElement | null {
  if (test === undefined) return null;
  if (test !== 'running' && !test.ok) return <FormError error={test.error} message={keyTestErrorMessage(test.error)} />;
  return (
    <p role="status" className="text-sm">
      {MODELS_COPY.testResult(test === 'running' ? MODELS_COPY.testRunning : KEY_TEST_COPY[test.outcome])}
    </p>
  );
}

/** True when the old result of a key says nothing about the key of now. */
const changedKey = (failure: KeyFailure): boolean => failure.unknownResult === true || failure.changedElsewhere === true;

/** The test state that a row shows. A row with a LOWER generation than the tested one is an old page, so its result stays. */
function testOf(row: KeyRow, test: KeyTest | undefined): KeyTest | undefined {
  if (!row.active || test === undefined) return undefined;
  if (test !== 'running' && test.ok && test.generation !== null && BigInt(row.generation) > BigInt(test.generation)) return undefined;
  return test;
}

export function KeyPanel({
  scopePrn,
  rows,
  showUsedBy,
  testable,
  actions,
}: {
  readonly scopePrn: string;
  readonly rows: readonly KeyRow[];
  readonly showUsedBy: boolean;
  /** True only if the gateway can test a key. */
  readonly testable: boolean;
  readonly actions: KeyActions;
}): ReactElement {
  const hydrated = useHydrated();
  const [open, setOpen] = useState<OpenForm>(null);
  const [result, setResult] = useState<PanelResult>(null);
  const { busy, run: runOne } = useOneAction();
  const [tests, setTests] = useState<ReadonlyMap<string, KeyTest>>(() => new Map());
  /** The number of the last test or change of each key. */
  const testNumberRef = useRef(new Map<string, number>());
  /** The calls that run now. */
  const callsRef = useRef(new Set<AbortController>());
  /** True after the cleanup. A save that runs then can still end, and must start no call. */
  const unmountedRef = useRef(false);

  useEffect(() => {
    // Set here too: StrictMode runs the effect, its cleanup and the effect again.
    unmountedRef.current = false;
    const calls = callsRef.current;
    return () => {
      unmountedRef.current = true;
      for (const call of calls) call.abort();
    };
  }, []);

  function nextNumber(keyId: string): number {
    const number = (testNumberRef.current.get(keyId) ?? 0) + 1;
    testNumberRef.current.set(keyId, number);
    return number;
  }

  /** The key changed, so an old result and a late answer say nothing about it. */
  function forgetTest(keyId: string): void {
    nextNumber(keyId);
    setTests((current) => new Map([...current].filter(([id]) => id !== keyId)));
  }

  async function runTest(keyId: string): Promise<void> {
    if (unmountedRef.current) return;
    const number = nextNumber(keyId);
    setTests((current) => new Map(current).set(keyId, 'running'));
    const call = new AbortController();
    callsRef.current.add(call);
    const answer = await requestKeyTest({ scopePrn, keyId }, call.signal);
    callsRef.current.delete(call);
    if (testNumberRef.current.get(keyId) !== number) return;
    setTests((current) => new Map(current).set(keyId, answer));
  }

  function run(work: () => Promise<void>): void {
    runOne(() => {
      setResult(null);
      setOpen((current) => (current === null ? null : { ...current, failure: null }));
    }, work);
  }

  function save(target: KeyRow | null, form: FormData): void {
    run(async () => {
      const state = await runAction(target === null ? actions.add : actions.replace, form);
      if (state === null) return;
      if (state.ok) {
        forgetTest(state.keyId);
        setOpen(null);
        setResult({ kind: 'done', message: MODELS_COPY.keySaved });
        // Not awaited: the save is complete now.
        if (testable && state.active) void runTest(state.keyId);
      } else {
        if (target !== null && changedKey(state)) forgetTest(target.id);
        setOpen({ target, failure: state });
      }
    });
  }

  function change(keyId: string, action: ChangeAction, message: string, form: FormData): void {
    run(async () => {
      const state = await runAction(action, form);
      if (state === null) return;
      if (state.ok || changedKey(state)) forgetTest(keyId);
      setResult(state.ok ? { kind: 'done', message } : { kind: 'failed', failure: state });
    });
  }

  const show = (target: KeyRow | null): void => {
    setResult(null);
    setOpen({ target, failure: null });
  };

  const controls = (row: KeyRow): ReactElement => (
    <div className="flex flex-wrap items-start gap-2 pt-1">
      {testable && row.active ? (
        <button
          type="button"
          disabled={tests.get(row.id) === 'running'}
          className={SECONDARY_BUTTON_CLASS}
          onClick={() => {
            void runTest(row.id);
          }}
        >
          {MODELS_COPY.testKey}
        </button>
      ) : null}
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
          change(row.id, actions.setState, row.active ? MODELS_COPY.keyDisabled : MODELS_COPY.keyEnabled, form);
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
          change(row.id, actions.remove, MODELS_COPY.keyDeleted, form);
        }}
      />
      <div className="flex w-full flex-col gap-1">
        {testable && !row.active ? <p className="text-muted-foreground text-sm">{MODELS_COPY.testDisabledKey}</p> : null}
        <TestMessage test={testOf(row, tests.get(row.id))} />
      </div>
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
