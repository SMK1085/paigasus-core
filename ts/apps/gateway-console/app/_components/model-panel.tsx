// SPDX-License-Identifier: Apache-2.0
//
// The models of a person who can change them or their grants (SMA-1019 spec § 5.2, § 5.3): with
// canManage "Add a model", and "Edit", "Disable" or "Enable" and "Delete" on each row. With `grants`
// "Grants" on each row, which opens one panel (./grant-panel.tsx). CLIENT component. The block
// renders it only when the view says canManage or canGrant. Each control exists only after hydration.
//
// ONE ACTION AT A TIME, run as ./panel-action.tsx says. A row result goes to one result region,
// because a row can go away with its action. A model name goes in a form field, never in a URL.
// The focus follows each action of the person (./focus.ts).
'use client';

import { useRef, useState, type ReactElement } from 'react';
import { PRIMARY_BUTTON_CLASS, SECONDARY_BUTTON_CLASS, SectionCard, useHydrated } from '@paigasus/ui';
import { MODELS_COPY } from '../(console)/models/copy';
import type { KeyRow, ModelChangeState, ModelRowView, ModelSaveState, WriteFailure } from '../(console)/models/view';
import { ConfirmButton } from './confirm-button';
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
  const { busy, run } = useOneAction();
  const requestFocus = useFocusRequest(!busy);
  const addButtonRef = useRef<HTMLButtonElement>(null);
  const formRef = useRef<HTMLDivElement>(null);
  const resultRef = useRef<HTMLDivElement>(null);
  /** The row button that opened the form, or null for "Add a model". */
  const openerRef = useRef<HTMLButtonElement | null>(null);
  /** The "Grants" button that opened the panel. */
  const grantsButtonRef = useRef<HTMLButtonElement | null>(null);
  /** The id of the model whose "Grants" panel is open. */
  const [grantsFor, setGrantsFor] = useState<string | null>(null);
  /** A model needs a key. */
  const usableKeys = keys !== null && keys.length > 0 ? keys : null;
  // With no key, neither form can save, and an unmounted form loses its typed values. So it closes,
  // and it does not come back when a key does. Set in the render, as React permits for own state.
  if (open !== null && usableKeys === null) setOpen(null);

  const start = (): void => {
    setResult(null);
    setOpen((current) => (current === null ? null : { ...current, failure: null }));
  };

  /** The button that opened the form. A row can be gone, and its result region stays. */
  const openerTarget: FocusTarget = () => (openerRef.current === null ? addButtonRef.current : openerRef.current.isConnected ? openerRef.current : resultRef.current);

  function save(target: ModelRowView | null, form: FormData): void {
    const from = document.activeElement;
    run(start, async () => {
      const state = await runAction(target === null ? actions.add : actions.edit, form);
      if (state === null) return;
      if (state.ok) {
        requestFocus(openerTarget, from);
        setOpen(null);
        setResult({ kind: 'done', message: state.replacedExisting ? MODELS_COPY.modelReplaced : MODELS_COPY.modelSaved });
      } else {
        requestFocus(() => errorTarget(formRef.current), from);
        setOpen({ target, failure: state });
      }
    });
  }

  /** `back` is where the focus goes after a success. An error goes to the result region. */
  function change(action: ChangeAction, message: string, form: FormData, back: FocusTarget): void {
    const from = document.activeElement;
    run(start, async () => {
      const state = await runAction(action, form);
      if (state === null) return;
      requestFocus(state.ok ? back : () => resultRef.current, from);
      setResult(state.ok ? { kind: 'done', message } : { kind: 'failed', failure: state });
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
        <button
          type="button"
          disabled={busy}
          aria-label={MODELS_COPY.rowAction(MODELS_COPY.editModel, row.name)}
          className={SECONDARY_BUTTON_CLASS}
          onClick={(event) => show(row, event.currentTarget)}
        >
          {MODELS_COPY.editModel}
        </button>
      )}
      <button
        type="button"
        disabled={busy}
        aria-label={MODELS_COPY.rowAction(row.active ? MODELS_COPY.disableModel : MODELS_COPY.enableModel, row.name)}
        className={SECONDARY_BUTTON_CLASS}
        onClick={(event) => {
          const button = event.currentTarget;
          const form = new FormData();
          form.set('scopePrn', scopePrn);
          form.set('modelId', row.id);
          form.set('name', row.name);
          form.set('state', row.active ? 'disabled' : 'active');
          change(actions.setState, row.active ? MODELS_COPY.modelDisabled : MODELS_COPY.modelEnabled, form, () => (button.isConnected ? button : resultRef.current));
        }}
      >
        {row.active ? MODELS_COPY.disableModel : MODELS_COPY.enableModel}
      </button>
      <ConfirmButton
        testId="delete-model"
        label={MODELS_COPY.deleteModel}
        accessibleName={MODELS_COPY.rowAction(MODELS_COPY.deleteModel, row.name)}
        confirmLabel={MODELS_COPY.confirmDeleteModel}
        confirmation={MODELS_COPY.deleteModelQuestion(row.name, canHaveGrants ? row.grantCount : 'none')}
        hidden={{ scopePrn, modelId: row.id, name: row.name }}
        disabled={busy}
        onConfirm={(form) => {
          change(actions.remove, MODELS_COPY.modelDeleted, form, () => resultRef.current);
        }}
      />
    </>
  );

  const controls = (row: ModelRowView): ReactElement => (
    <div className="flex flex-wrap items-start gap-2 pt-1">
      {grants === undefined ? null : (
        <button
          type="button"
          aria-expanded={grantsFor === row.id}
          aria-label={MODELS_COPY.rowAction(MODELS_COPY.grants(row.grantCount), row.name)}
          className={SECONDARY_BUTTON_CLASS}
          onClick={(event) => {
            grantsButtonRef.current = event.currentTarget;
            setGrantsFor((current) => (current === row.id ? null : row.id));
          }}
        >
          {MODELS_COPY.grants(row.grantCount)}
        </button>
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
      <button ref={addButtonRef} type="button" disabled={busy} className={PRIMARY_BUTTON_CLASS} onClick={() => show(null, null)}>
        {MODELS_COPY.addModel}
      </button>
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
    </SectionCard>
  );
}
