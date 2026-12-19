// SPDX-License-Identifier: Apache-2.0
//
// The Tools panel of one API key (SMA-917). Two components in one
// file. A COPY of ts/apps/iam-console/app/(console)/orgs/_tools/tool-grant-panel.tsx (plan D16: two products,
// two copies; nothing gates a divergence). This app has one subject, an API key, so it has no `noun` prop.
// Fix a defect in both copies.
//
// The parent of the panel gives it a `key` that is the STABLE SUBJECT, never the revision. An
// accepted write gives a new revision, and the refreshed page and the action result commit
// together. A key that holds the revision would mount a new panel and drop "Tools saved.".
// ToolGrantEditor is keyed by the revision AND canManage instead: a new revision resets the edit
// state to the new server data, and the result survives. A lost manage permission keeps the
// revision, so canManage is in the key too. Without it, unsaved edits would show as the stored grant.
//
// React 19 traps, each settled by a measurement in the plan:
//  - The save form uses onSubmit, not `<form action>`. React 19 calls form.reset() after a form
//    action. A controlled checkbox then goes back to its state at mount on the screen, while the
//    React state and the hidden inputs keep the selection.
//  - Every dispatch runs in startTransition. A useActionState dispatch outside a transition gives a
//    React error and no correct pending state.
//  - A rejected action promise is caught. Otherwise useActionState throws to the (console) error
//    boundary and the page unmounts.
//  - "Inherit all" is a SIBLING of the save form. ConfirmButton renders its own form.
'use client';

import { startTransition, useActionState, useState, type ReactElement } from 'react';
import { PRIMARY_BUTTON_CLASS, SECONDARY_BUTTON_CLASS, ChecklistPicker, type ChecklistItem } from '@paigasus/ui';
import type { ActionResult, FormAction } from '@paigasus/console-core';
import type { ToolGrantOk } from '@paigasus/console-core';
import type { PaigasusError } from '@paigasus/sdk/errors/types';
import { ConfirmButton } from './confirm-button';
import { FormError } from './form-error';
import { useHydrated } from './use-hydrated';
import { TOOLS_COPY } from '../(console)/tool-grants/copy';

export type ToolGrantActions = { readonly save: FormAction; readonly inherit: FormAction };

type Control = 'save' | 'inherit';
type PanelCommand = { readonly control: Control; readonly form: FormData };
type PanelState = null | { readonly control: Control; readonly result: ActionResult; readonly unreached: boolean };

/** A client-built error for a rejected action. It has no correlation id. A rejection does not prove that the write failed: it can be complete. */
function unreachedError(): PaigasusError {
  return {
    presentation: 'generic',
    domain: null,
    reason: null,
    rawReason: null,
    rawDomain: null,
    message: TOOLS_COPY.unreached,
    correlationId: null,
    requestId: null,
    retryable: null,
    metadata: {},
    transport: { kind: 'transport', cause: 'network' },
  };
}

function subjectFields(view: ToolGrantOk): { subjectKind: string; subject: string; expectedRevision: string } {
  return {
    subjectKind: view.subject.kind,
    subject: view.subject.kind === 'node' ? view.subject.prn : view.subject.id,
    expectedRevision: view.revision,
  };
}

export function ToolGrantPanel({ view, keyPrefix, actions }: { readonly view: ToolGrantOk; readonly keyPrefix: string; readonly actions: ToolGrantActions }): ReactElement {
  async function run(_previous: PanelState, command: PanelCommand): Promise<PanelState> {
    try {
      const result = await (command.control === 'save' ? actions.save(null, command.form) : actions.inherit(null, command.form));
      return result === null ? null : { control: command.control, result, unreached: false };
    } catch {
      return { control: command.control, result: { ok: false, error: unreachedError() }, unreached: true };
    }
  }
  const [state, dispatch, pending] = useActionState(run, null);
  // An edit dismisses the result that shows now. A new result is a new object, so it shows. The
  // remount of the editor after a refresh does not call onEdit, so "Tools saved." survives it.
  const [dismissed, setDismissed] = useState<PanelState>(null);
  const shown = pending || state === dismissed ? null : state;

  return (
    <section aria-label={TOOLS_COPY.title} data-testid="tool-grant-panel" className="flex flex-col gap-3">
      <h4 className="text-base font-medium">{`Tools of key ${keyPrefix}`}</h4>
      <div data-testid="tool-grant-result">
        {shown === null ? null : shown.result.ok ? (
          <p role="status" className="text-sm">
            {shown.control === 'save' ? TOOLS_COPY.saved : TOOLS_COPY.inherited}
          </p>
        ) : (
          <FormError error={shown.result.error} message={shown.unreached ? TOOLS_COPY.unreached : undefined} />
        )}
      </div>
      <ToolGrantEditor
        key={`${view.revision}:${String(view.canManage)}`}
        view={view}
        pending={pending}
        dispatch={dispatch}
        onEdit={() => {
          setDismissed(state);
        }}
      />
    </section>
  );
}

function pickerItems(view: ToolGrantOk, selected: ReadonlySet<string>): ChecklistItem[] {
  const parents = new Set(view.parentEffective.map((entry) => entry.name));
  // The mark says that a tool is new and not selected, so it goes away while the tool is selected.
  const items: ChecklistItem[] = view.parentEffective.map((entry) => (entry.newNotSelected && !selected.has(entry.name) ? { value: entry.name, mark: TOOLS_COPY.newMark } : { value: entry.name }));
  // Every stored name is an item, so the picker never drops one. A name that is not effective sits
  // in its own group, with the reason in a note.
  for (const stored of view.names) {
    if (parents.has(stored.name)) continue;
    const note = stored.state === 'not-in-catalog' ? TOOLS_COPY.notInCatalog : stored.state === 'blocked-above' ? TOOLS_COPY.blockedAt(stored.blockedAt) : undefined;
    items.push({ value: stored.name, group: TOOLS_COPY.unavailableGroup, ...(note === undefined ? {} : { note }) });
  }
  return items;
}

function ToolGrantEditor({
  view,
  pending,
  dispatch,
  onEdit,
}: {
  readonly view: ToolGrantOk;
  readonly pending: boolean;
  readonly dispatch: (command: PanelCommand) => void;
  readonly onEdit: () => void;
}): ReactElement {
  const hydrated = useHydrated();
  const [editing, setEditing] = useState(view.restricted);
  const [selected, setSelected] = useState<ReadonlySet<string>>(() => (view.restricted ? new Set(view.names.map((entry) => entry.name)) : new Set<string>()));
  const changeSelected = (next: ReadonlySet<string>): void => {
    setSelected(next);
    onEdit();
  };
  // The read-only list follows the page, so a refresh that adds a parent tool shows it checked.
  const allParents: ReadonlySet<string> = new Set(view.parentEffective.map((entry) => entry.name));
  const items = pickerItems(view, editing ? selected : allParents);
  const fields = subjectFields(view);
  const emptyMessage = items.length === 0 ? TOOLS_COPY.emptyCatalog : undefined;
  const notice = view.enforcement === 'enforced' ? null : TOOLS_COPY.notice[view.enforcement];

  const header = (
    <>
      <p className="text-muted-foreground text-sm">{TOOLS_COPY.apiKeysOnly}</p>
      {notice === null ? null : <p className="text-sm">{notice}</p>}
    </>
  );

  if (!editing) {
    return (
      <div className="flex flex-col gap-3">
        {header}
        <p className="text-sm">{TOOLS_COPY.inherits('key')}</p>
        <ChecklistPicker items={items} selected={allParents} onSelectedChange={setSelected} label={TOOLS_COPY.title} readOnly emptyMessage={emptyMessage} />
        {view.canManage && hydrated ? (
          <div>
            <button
              type="button"
              disabled={pending}
              className={SECONDARY_BUTTON_CLASS}
              onClick={() => {
                setSelected(allParents);
                setEditing(true);
                onEdit();
              }}
            >
              {TOOLS_COPY.restrict}
            </button>
          </div>
        ) : null}
      </div>
    );
  }

  return (
    <div className="flex flex-col gap-3">
      {header}
      {view.restricted && view.setByLabel !== null ? <p className="text-muted-foreground text-sm break-all">{TOOLS_COPY.setBy(view.setByLabel, view.setAtLevel, view.updatedAt)}</p> : null}
      {view.canManage ? null : (
        <>
          <p className="text-sm">{TOOLS_COPY.readOnly}</p>
          <ChecklistPicker items={items} selected={selected} onSelectedChange={changeSelected} label={TOOLS_COPY.title} readOnly emptyMessage={emptyMessage} />
        </>
      )}
      {!view.canManage ? null : (
        <form
          className="flex flex-col gap-3"
          onSubmit={(event) => {
            event.preventDefault();
            const form = new FormData(event.currentTarget);
            startTransition(() => {
              dispatch({ control: 'save', form });
            });
          }}
        >
          <input type="hidden" name="subjectKind" value={fields.subjectKind} />
          <input type="hidden" name="subject" value={fields.subject} />
          <input type="hidden" name="expectedRevision" value={fields.expectedRevision} />
          <ChecklistPicker items={items} selected={selected} onSelectedChange={changeSelected} label={TOOLS_COPY.title} name="names" readOnly={pending || !hydrated} emptyMessage={emptyMessage} />
          {items.some((item) => selected.has(item.value)) ? null : <p className="text-sm">{TOOLS_COPY.emptyWarning}</p>}
          <div className="flex gap-2">
            {/* A native submit before hydration is a GET that puts the names in the URL. */}
            <button type="submit" disabled={pending || !hydrated} className={PRIMARY_BUTTON_CLASS}>
              {TOOLS_COPY.save}
            </button>
            {view.restricted ? null : (
              <button
                type="button"
                disabled={pending}
                className={SECONDARY_BUTTON_CLASS}
                onClick={() => {
                  // Back to the read-only list. The next restrict starts again from every parent tool.
                  setSelected(allParents);
                  setEditing(false);
                  onEdit();
                }}
              >
                {TOOLS_COPY.cancel}
              </button>
            )}
          </div>
        </form>
      )}
      {view.canManage && view.restricted ? (
        <ConfirmButton
          testId="tool-grant-inherit"
          label={TOOLS_COPY.inheritAll}
          confirmLabel={TOOLS_COPY.confirm}
          confirmation={TOOLS_COPY.inheritConfirm('key')}
          hidden={fields}
          disabled={pending || !hydrated}
          onConfirm={(form) => {
            startTransition(() => {
              dispatch({ control: 'inherit', form });
            });
          }}
        />
      ) : null}
    </div>
  );
}
