// SPDX-License-Identifier: Apache-2.0
//
// The models of a person who can change them or their grants (SMA-1019 spec § 5.2, § 5.3): with
// canManage "Add a model", and "Edit", "Disable" or "Enable" and "Delete" on each row. With `grants`
// "Grants" on each row, which opens one panel (./grant-panel.tsx). CLIENT component. The block
// renders it only when the view says canManage or canGrant. Each control exists only after hydration.
//
// ONE ACTION AT A TIME, run as ./panel-action.tsx says. A row result goes to one result region,
// because a row can go away with its action. A model name goes in a form field, never in a URL.
//
// MESSAGES (SMA-1107 spec § 3.1, § 5). A save closes the form and a delete removes the row, so each
// shows a toast. "Enable" and "Disable" keep the row, so their text stays in the result region.
// "Delete" asks in ONE ConfirmDialog of the panel. A refusal stays in the dialog.
// The focus follows each action of the person (./focus.ts).
'use client';

import { startTransition, useRef, useState, type ReactElement } from 'react';
import { Button, ConfirmDialog, SectionCard, useHydrated, useToast } from '@paigasus/ui';
import { MODELS_COPY } from '../(console)/models/copy';
import type { KeyRow, ModelChangeState, ModelRowView, ModelSaveState, WriteFailure } from '../(console)/models/view';
import { FIRST_FIELD, errorTarget, useFocusRequest, type FocusTarget } from './focus';
import { GrantPanel, type GrantActions } from './grant-panel';
import { ModelForm } from './model-form';
import { ModelsSection } from './model-sections';
import { ResultMessage, runAction, useOneAction, type PanelResult } from './panel-action';

type SaveAction = (previous: ModelSaveState, form: FormData) => Promise<ModelSaveState>;
type ChangeAction = (previous: ModelChangeState, form: FormData) => Promise<ModelChangeState>;

export type ModelActions = { readonly add: SaveAction; readonly edit: SaveAction; readonly setState: ChangeAction; readonly remove: ChangeAction };

/** The open form. An edit keeps the row as it was when the form opened. */
type OpenForm = { readonly target: ModelRowView | null; readonly failure: WriteFailure | null } | null;

/** The delete question. The row stays here while the dialog closes, so its text does not change. */
type Question = { readonly open: boolean; readonly row: ModelRowView; readonly failure: WriteFailure | null } | null;

export function ModelPanel({
  scopePrn,
  rows,
  keys,
  canHaveGrants,
  actions,
  canManage = true,
  grants,
}: {
  readonly scopePrn: string;
  readonly rows: readonly ModelRowView[];
  /** The keys of this level, or null when they did not load. */
  readonly keys: readonly KeyRow[] | null;
  /** False for a project: IAM permits no grant of its models. */
  readonly canHaveGrants: boolean;
  readonly actions: ModelActions;
  /** False for a person who can only change grants. */
  readonly canManage?: boolean;
  /** The grant actions, for a person who can change grants. */
  readonly grants?: GrantActions;
}): ReactElement {
  const hydrated = useHydrated();
  const [open, setOpen] = useState<OpenForm>(null);
  const [result, setResult] = useState<PanelResult>(null);
  const { busy, run: runOne } = useOneAction();
  const toast = useToast();
  /** The action that runs, so only its button shows that it waits. */
  const [running, setRunning] = useState('');
  const [question, setQuestion] = useState<Question>(null);
  /** The "Delete" button that asked, and true after its model was deleted. */
  const deleteButtonRef = useRef<HTMLButtonElement | null>(null);
  const deletedRef = useRef(false);
  const requestFocus = useFocusRequest(!busy);
  const addButtonRef = useRef<HTMLButtonElement>(null);
  const formRef = useRef<HTMLDivElement>(null);
  const resultRef = useRef<HTMLDivElement>(null);
  /** The row button that opened the form, or null for "Add a model". */
  const openerRef = useRef<HTMLButtonElement | null>(null);
  /** The "Grants" button of the open panel. It is the button in the document, also after a new mount. */
  const grantsButtonRef = useRef<HTMLButtonElement | null>(null);
  /** The id of the model whose "Grants" panel is open. */
  const [grantsFor, setGrantsFor] = useState<string | null>(null);
  /** True after a click that opens the panel, until the panel takes it. */
  const grantsOpenedRef = useRef(false);
  const takeGrantsFocus = (): boolean => {
    const opened = grantsOpenedRef.current;
    grantsOpenedRef.current = false;
    return opened;
  };
  /** A model needs a key. */
  const usableKeys = keys !== null && keys.length > 0 ? keys : null;
  // With no key, neither form can save, and an unmounted form loses its typed values. So it closes,
  // and it does not come back when a key does. Set in the render, as React permits for own state.
  if (open !== null && usableKeys === null) setOpen(null);

  function run(name: string, work: () => Promise<void>): void {
    runOne(() => {
      setRunning(name);
      // Here, not in `work`: an update in `work` is part of the transition, so it shows only at the end.
      setQuestion((current) => (current === null ? null : { ...current, failure: null }));
      setResult(null);
      setOpen((current) => (current === null ? null : { ...current, failure: null }));
    }, work);
  }

  /** The button that opened the form. A row can be gone, and its result region stays. */
  const openerTarget: FocusTarget = () => (openerRef.current === null ? addButtonRef.current : openerRef.current.isConnected ? openerRef.current : resultRef.current);

  function save(target: ModelRowView | null, form: FormData): void {
    const from = document.activeElement;
    run('save', async () => {
      const state = await runAction(target === null ? actions.add : actions.edit, form);
      if (state === null) return;
      if (state.ok) {
        requestFocus(openerTarget, from);
        setOpen(null);
        toast(state.replacedExisting ? MODELS_COPY.modelReplaced : MODELS_COPY.modelSaved);
      } else {
        requestFocus(() => errorTarget(formRef.current), from);
        startTransition(() => {
          setOpen({ target, failure: state });
        });
      }
    });
  }

  /** `back` is where the focus goes after a success. An error goes to the result region. */
  function change(modelId: string, action: ChangeAction, message: string, form: FormData, back: FocusTarget): void {
    const from = document.activeElement;
    run(`state:${modelId}`, async () => {
      const state = await runAction(action, form);
      if (state === null) return;
      requestFocus(state.ok ? back : () => resultRef.current, from);
      // A state update after an `await` is not part of the transition. `startTransition` makes the result
      // show in the commit that ends the pending state, so the row buttons are enabled then.
      startTransition(() => {
        setResult(state.ok ? { kind: 'done', message } : { kind: 'failed', failure: state });
      });
    });
  }

  function remove(row: ModelRowView): void {
    const form = new FormData();
    form.set('scopePrn', scopePrn);
    form.set('modelId', row.id);
    form.set('name', row.name);
    run('remove', async () => {
      const state = await runAction(actions.remove, form);
      if (state === null) return;
      if (state.ok) {
        deletedRef.current = true;
        setQuestion((current) => (current === null ? null : { ...current, open: false }));
        toast(MODELS_COPY.modelDeleted);
      } else {
        // A state update after an `await` is not part of the transition. `startTransition` makes the
        // refusal show in the commit that ends the pending state, so the dialog controls are enabled then.
        startTransition(() => {
          setQuestion((current) => (current === null ? null : { ...current, failure: state }));
        });
      }
    });
  }

  const show = (target: ModelRowView | null, opener: HTMLButtonElement | null): void => {
    openerRef.current = opener;
    requestFocus(() => formRef.current?.querySelector<HTMLElement>(FIRST_FIELD));
    setResult(null);
    setOpen({ target, failure: null });
  };

  const manageControls = (row: ModelRowView): ReactElement => (
    <>
      {usableKeys === null ? null : (
        <Button disabled={busy} aria-label={MODELS_COPY.rowAction(MODELS_COPY.editModel, row.name)} onClick={(event) => show(row, event.currentTarget)}>
          {MODELS_COPY.editModel}
        </Button>
      )}
      <Button
        disabled={busy}
        pending={busy && running === `state:${row.id}`}
        aria-label={MODELS_COPY.rowAction(row.active ? MODELS_COPY.disableModel : MODELS_COPY.enableModel, row.name)}
        onClick={(event) => {
          const button = event.currentTarget;
          const form = new FormData();
          form.set('scopePrn', scopePrn);
          form.set('modelId', row.id);
          form.set('name', row.name);
          form.set('state', row.active ? 'disabled' : 'active');
          change(row.id, actions.setState, row.active ? MODELS_COPY.modelDisabled : MODELS_COPY.modelEnabled, form, () => (button.isConnected ? button : resultRef.current));
        }}
      >
        {row.active ? MODELS_COPY.disableModel : MODELS_COPY.enableModel}
      </Button>
      <Button
        disabled={busy}
        aria-label={MODELS_COPY.rowAction(MODELS_COPY.deleteModel, row.name)}
        onClick={(event) => {
          deleteButtonRef.current = event.currentTarget;
          deletedRef.current = false;
          setQuestion({ open: true, row, failure: null });
        }}
      >
        {MODELS_COPY.deleteModel}
      </Button>
    </>
  );

  const controls = (row: ModelRowView): ReactElement => (
    <div className="flex flex-wrap items-start gap-2 pt-1">
      {grants === undefined ? null : (
        <Button
          ref={grantsFor === row.id ? grantsButtonRef : undefined}
          aria-expanded={grantsFor === row.id}
          aria-label={MODELS_COPY.rowAction(MODELS_COPY.grants(row.grantCount), row.name)}
          onClick={() => {
            grantsOpenedRef.current = grantsFor !== row.id;
            setGrantsFor((current) => (current === row.id ? null : row.id));
          }}
        >
          {MODELS_COPY.grants(row.grantCount)}
        </Button>
      )}
      {canManage ? manageControls(row) : null}
      {grants === undefined || grantsFor !== row.id ? null : (
        // A full line, so the panel is below the row buttons at each window width.
        <div className="w-full">
          <GrantPanel
            scopePrn={scopePrn}
            modelId={row.id}
            modelName={row.name}
            actions={grants}
            takeFocus={takeGrantsFocus}
            onClose={() => {
              // At once, not with requestFocus: that waits for the end of a model write, and holds
              // only one request. No write disables the "Grants" button.
              grantsButtonRef.current?.focus();
              setGrantsFor(null);
            }}
          />
        </div>
      )}
    </div>
  );

  const add =
    canManage && usableKeys !== null && hydrated && open === null ? (
      <Button ref={addButtonRef} variant="primary" disabled={busy} onClick={() => show(null, null)}>
        {MODELS_COPY.addModel}
      </Button>
    ) : null;

  return (
    <SectionCard title={MODELS_COPY.modelsTitle} data-testid="models" actions={add}>
      {canManage && usableKeys === null ? <p className="text-muted-foreground text-sm">{keys === null ? MODELS_COPY.keysNotLoaded : MODELS_COPY.addKeyFirst}</p> : null}
      {open === null || usableKeys === null ? null : (
        <div ref={formRef}>
          <ModelForm
            key={open.target?.id ?? 'new'}
            scopePrn={scopePrn}
            target={open.target}
            keys={usableKeys}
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
      <div ref={resultRef} tabIndex={-1} data-testid="model-result" className="flex flex-col gap-2">
        <ResultMessage result={result} />
      </div>
      <ModelsSection rows={rows} {...(hydrated && { controls })} />
      {question === null ? null : (
        <ConfirmDialog
          data-testid="delete-model"
          open={question.open}
          onOpenChange={(next) => {
            setQuestion((current) => (current === null ? null : { ...current, open: next }));
          }}
          title={MODELS_COPY.deleteModelTitle}
          description={MODELS_COPY.deleteModelQuestion(question.row.name, canHaveGrants ? question.row.grantCount : 'none')}
          confirmLabel={MODELS_COPY.confirmDeleteModel}
          pending={busy && running === 'remove'}
          error={question.failure === null ? undefined : <ResultMessage result={{ kind: 'failed', failure: question.failure }} />}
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
