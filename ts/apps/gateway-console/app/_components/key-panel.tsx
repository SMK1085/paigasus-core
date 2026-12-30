// SPDX-License-Identifier: Apache-2.0
//
// The vendor keys of a person who can change them (SMA-1019 spec § 5.2, § 5.3): "Add a key", and
// "Test", "Replace key", "Disable" or "Enable" and "Delete" on each row. CLIENT component. The block renders
// it only when the view says canManage. Each control exists only after hydration.
//
// ONE ACTION AT A TIME, run as ./panel-action.tsx says. A row result goes to one result region,
// because a row can go away with its action.
//
// MESSAGES (SMA-1107 spec § 3.1, § 5). A save closes the form and a delete removes the row, so each
// shows a toast. "Enable" and "Disable" keep the row, so their text stays in the result region.
// "Delete" asks in ONE ConfirmDialog of the panel. A refusal stays in the dialog.
//
// THE FOCUS follows each action of the person (./focus.ts): into the form that opens, to an error,
// back to the button, or to the result region. The key test moves it at no time, so "Test" is
// `aria-disabled` while its test runs: a `disabled` button loses the focus.
//
// THE KEY TEST is not one of these actions, and no Server Action: Next runs the actions of a tab one
// at a time, and a test can take 25 s. It goes to a route (../(console)/models/key-test-request.ts).
// It has its own state for each key and takes no lock: "Saved." stays next to its result, and the
// other controls stay usable. Each start and each change of a key gives the key a new number, and
// only the answer of the last number is kept. A result of an older generation of the key, or of a
// disabled key, is not shown. Leaving the page aborts the calls, and a save that ends after that
// starts no test.
'use client';

import { startTransition, useEffect, useRef, useState, type ReactElement } from 'react';
import { Button, ConfirmDialog, SectionCard, useHydrated, useToast } from '@paigasus/ui';
import { MODELS_COPY } from '../(console)/models/copy';
import { KEY_TEST_COPY, keyTestErrorMessage, type KeyTestState } from '../(console)/models/key-test';
import { requestKeyTest } from '../(console)/models/key-test-request';
import type { KeyChangeState, KeyFailure, KeyRow, KeySaveState } from '../(console)/models/view';
import { FIRST_FIELD, errorTarget, useFocusRequest, type FocusTarget } from './focus';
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

/** The delete question. The row stays here while the dialog closes, so its text does not change. */
type Question = { readonly open: boolean; readonly row: KeyRow; readonly failure: KeyFailure | null } | null;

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
  const toast = useToast();
  /** The action that runs, so only its button shows that it waits. */
  const [running, setRunning] = useState('');
  const [question, setQuestion] = useState<Question>(null);
  /** The "Delete" button that asked, and true after its key was deleted. */
  const deleteButtonRef = useRef<HTMLButtonElement | null>(null);
  const deletedRef = useRef(false);
  const requestFocus = useFocusRequest(!busy);
  const addButtonRef = useRef<HTMLButtonElement>(null);
  const formRef = useRef<HTMLDivElement>(null);
  const resultRef = useRef<HTMLDivElement>(null);
  /** The row button that opened the form, or null for "Add a key". */
  const openerRef = useRef<HTMLButtonElement | null>(null);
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

  function run(name: string, work: () => Promise<void>): void {
    runOne(() => {
      setRunning(name);
      setResult(null);
      setOpen((current) => (current === null ? null : { ...current, failure: null }));
      // Here, not in `work`: an update in `work` is part of the transition, so it shows only at the end.
      setQuestion((current) => (current === null ? null : { ...current, failure: null }));
    }, work);
  }

  /** The button that opened the form. A row can be gone, and its result region stays. */
  const openerTarget: FocusTarget = () => (openerRef.current === null ? addButtonRef.current : openerRef.current.isConnected ? openerRef.current : resultRef.current);

  function save(target: KeyRow | null, form: FormData): void {
    const from = document.activeElement;
    run('save', async () => {
      const state = await runAction(target === null ? actions.add : actions.replace, form);
      if (state === null) return;
      if (state.ok) {
        forgetTest(state.keyId);
        requestFocus(openerTarget, from);
        setOpen(null);
        toast(MODELS_COPY.keySaved);
        // Not awaited: the save is complete now.
        if (testable && state.active) void runTest(state.keyId);
      } else {
        if (target !== null && changedKey(state)) forgetTest(target.id);
        requestFocus(() => errorTarget(formRef.current), from);
        startTransition(() => {
          setOpen({ target, failure: state });
        });
      }
    });
  }

  /** `back` is where the focus goes after a success. An error goes to the result region. */
  function change(keyId: string, action: ChangeAction, message: string, form: FormData, back: FocusTarget): void {
    const from = document.activeElement;
    run(`state:${keyId}`, async () => {
      const state = await runAction(action, form);
      if (state === null) return;
      if (state.ok || changedKey(state)) forgetTest(keyId);
      requestFocus(state.ok ? back : () => resultRef.current, from);
      // A state update after an `await` is not part of the transition. `startTransition` makes the result
      // show in the commit that ends the pending state, so the row buttons are enabled then.
      startTransition(() => {
        setResult(state.ok ? { kind: 'done', message } : { kind: 'failed', failure: state });
      });
    });
  }

  function remove(row: KeyRow): void {
    const form = new FormData();
    form.set('scopePrn', scopePrn);
    form.set('keyId', row.id);
    form.set('name', row.name);
    run('remove', async () => {
      const state = await runAction(actions.remove, form);
      if (state === null) return;
      if (state.ok || changedKey(state)) forgetTest(row.id);
      if (state.ok) {
        deletedRef.current = true;
        setQuestion((current) => (current === null ? null : { ...current, open: false }));
        toast(MODELS_COPY.keyDeleted);
      } else {
        // A state update after an `await` is not part of the transition. `startTransition` makes the
        // refusal show in the commit that ends the pending state, so the dialog controls are enabled then.
        startTransition(() => {
          setQuestion((current) => (current === null ? null : { ...current, failure: state }));
        });
      }
    });
  }

  const show = (target: KeyRow | null, opener: HTMLButtonElement | null): void => {
    openerRef.current = opener;
    requestFocus(() => formRef.current?.querySelector<HTMLElement>(FIRST_FIELD));
    setResult(null);
    setOpen({ target, failure: null });
  };

  const controls = (row: KeyRow): ReactElement => (
    <div className="flex flex-wrap items-start gap-2 pt-1">
      {testable && row.active ? (
        <Button
          aria-disabled={tests.get(row.id) === 'running' || undefined}
          aria-label={MODELS_COPY.rowAction(MODELS_COPY.testKey, row.name)}
          onClick={() => {
            if (tests.get(row.id) !== 'running') void runTest(row.id);
          }}
        >
          {MODELS_COPY.testKey}
        </Button>
      ) : null}
      <Button disabled={busy} aria-label={MODELS_COPY.rowAction(MODELS_COPY.replaceKey, row.name)} onClick={(event) => show(row, event.currentTarget)}>
        {MODELS_COPY.replaceKey}
      </Button>
      <Button
        disabled={busy}
        pending={busy && running === `state:${row.id}`}
        aria-label={MODELS_COPY.rowAction(row.active ? MODELS_COPY.disableKey : MODELS_COPY.enableKey, row.name)}
        onClick={(event) => {
          const button = event.currentTarget;
          const form = new FormData();
          form.set('scopePrn', scopePrn);
          form.set('keyId', row.id);
          form.set('state', row.active ? 'disabled' : 'active');
          change(row.id, actions.setState, row.active ? MODELS_COPY.keyDisabled : MODELS_COPY.keyEnabled, form, () => (button.isConnected ? button : resultRef.current));
        }}
      >
        {row.active ? MODELS_COPY.disableKey : MODELS_COPY.enableKey}
      </Button>
      <Button
        disabled={busy}
        aria-label={MODELS_COPY.rowAction(MODELS_COPY.deleteKey, row.name)}
        onClick={(event) => {
          deleteButtonRef.current = event.currentTarget;
          deletedRef.current = false;
          setQuestion({ open: true, row, failure: null });
        }}
      >
        {MODELS_COPY.deleteKey}
      </Button>
      <div className="flex w-full flex-col gap-1">
        {testable && !row.active ? <p className="text-muted-foreground text-sm">{MODELS_COPY.testDisabledKey}</p> : null}
        <TestMessage test={testOf(row, tests.get(row.id))} />
      </div>
    </div>
  );

  const add =
    hydrated && open === null ? (
      <Button ref={addButtonRef} variant="primary" disabled={busy} onClick={() => show(null, null)}>
        {MODELS_COPY.addKey}
      </Button>
    ) : null;

  return (
    <SectionCard title={MODELS_COPY.keysTitle} data-testid="model-keys" actions={add}>
      {open === null ? null : (
        <div ref={formRef}>
          <KeyForm
            key={open.target?.id ?? 'new'}
            scopePrn={scopePrn}
            target={open.target}
            busy={busy}
            saving={busy && running === 'save'}
            failure={open.failure}
            onSubmit={(form) => {
              save(open.target, form);
            }}
            onTrySave={() => {
              setOpen((current) => (current === null ? null : { ...current, failure: null }));
            }}
            onCancel={() => {
              requestFocus(openerTarget);
              setOpen(null);
            }}
          />
        </div>
      )}
      <div ref={resultRef} tabIndex={-1} data-testid="key-result" className="flex flex-col gap-2">
        <ResultMessage result={result} />
      </div>
      <KeysSection rows={rows} showUsedBy={showUsedBy} {...(hydrated && { controls })} />
      {question === null ? null : (
        <ConfirmDialog
          data-testid="delete-model-key"
          open={question.open}
          onOpenChange={(next) => {
            setQuestion((current) => (current === null ? null : { ...current, open: next }));
          }}
          title={MODELS_COPY.deleteKeyTitle}
          description={MODELS_COPY.deleteKeyQuestion(question.row.name)}
          confirmLabel={MODELS_COPY.confirmDeleteKey}
          pending={busy && running === 'remove'}
          error={question.failure === null ? undefined : <ResultMessage result={{ kind: 'failed', failure: question.failure, subject: question.row.name }} />}
          onConfirm={() => {
            remove(question.row);
          }}
          onCloseAutoFocus={(event) => {
            // After a delete the row and its button are gone, so the focus goes to the result region.
            if (!deletedRef.current && deleteButtonRef.current?.isConnected === true) return;
            event.preventDefault();
            resultRef.current?.focus();
          }}
        />
      )}
    </SectionCard>
  );
}
