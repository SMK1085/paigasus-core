// SPDX-License-Identifier: Apache-2.0
//
// The Tools panel of one subject (SMA-917, SMA-1111): a team, a project or an API key. All
// consoles use this file. The app gives the two actions and `renderError`, because this package
// does not import the SDK.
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
//  - "Inherit all" asks in a ConfirmDialog. The dialog is outside the keyed editor, so a success
//    can move the focus after the editor mounts again. The dialog is open only for the revision
//    that it asked about. A refresh with a new revision closes it, and the result then shows in
//    the panel.
'use client';

import { startTransition, useActionState, useRef, useState, type ReactElement, type ReactNode } from 'react';
import { Button, ChecklistPicker, ConfirmDialog, SubmitButton, formatDate, useHydrated, type ChecklistItem } from '@paigasus/ui';
import { FormErrorView } from '../errors/error-views';
import { TOOLS_COPY, type ToolGrantNoun } from './copy';

type Level = 'organization' | 'team' | 'project';

/** The fields of console-core's `ToolGrantOk` that the panel reads, with equal types. */
export type ToolGrantPanelView = {
  readonly subject: { readonly kind: 'node'; readonly prn: string } | { readonly kind: 'key'; readonly id: string };
  readonly restricted: boolean;
  /** uint64 as a decimal string; "0" when not restricted. */
  readonly revision: string;
  readonly names: readonly { readonly name: string; readonly state: 'effective' | 'blocked-above' | 'not-in-catalog'; readonly blockedAt: Level | null }[];
  readonly parentEffective: readonly { readonly name: string; readonly newNotSelected: boolean }[];
  readonly setByLabel: string | null;
  readonly setAtLevel: Level | null;
  /** An ISO date or time. */
  readonly updatedAt: string | null;
  readonly canManage: boolean;
  readonly enforcement: 'enforced' | 'off' | 'log-only' | 'no-tenant-set';
};

export type ToolGrantResult<E> = { readonly ok: true } | { readonly ok: false; readonly error: E };
export type ToolGrantFormAction<E> = (previous: ToolGrantResult<E> | null, form: FormData) => Promise<ToolGrantResult<E> | null>;
export type ToolGrantPanelActions<E> = { readonly save: ToolGrantFormAction<E>; readonly inherit: ToolGrantFormAction<E> };

export type ToolGrantPanelProps<E> = {
  readonly view: ToolGrantPanelView;
  readonly noun: ToolGrantNoun;
  /** An h3 above the panel, for example 'Tools of key pk_12'. */
  readonly heading?: string;
  /** The name of the subject for the confirm dialog, when the page shows no panel heading. */
  readonly subjectName?: string;
  readonly actions: ToolGrantPanelActions<E>;
  readonly renderError: (error: E) => ReactNode;
};

type Control = 'save' | 'inherit';
type PanelCommand = { readonly control: Control; readonly form: FormData };
/** 'unreached' is a rejected action. A rejection does not prove that the write failed: it can be complete. */
type PanelState<E> = null | { readonly control: Control; readonly result: ToolGrantResult<E> | 'unreached' };

function subjectFields(view: ToolGrantPanelView): { subjectKind: string; subject: string; expectedRevision: string } {
  return {
    subjectKind: view.subject.kind,
    subject: view.subject.kind === 'node' ? view.subject.prn : view.subject.id,
    expectedRevision: view.revision,
  };
}

export function ToolGrantPanel<E>({ view, noun, heading, subjectName, actions, renderError }: ToolGrantPanelProps<E>): ReactElement {
  const objectName = heading ?? subjectName;
  async function run(_previous: PanelState<E>, command: PanelCommand): Promise<PanelState<E>> {
    try {
      const result = await (command.control === 'save' ? actions.save(null, command.form) : actions.inherit(null, command.form));
      return result === null ? null : { control: command.control, result };
    } catch {
      return { control: command.control, result: 'unreached' };
    }
  }
  const [state, dispatch, pending] = useActionState(run, null);
  // An edit dismisses the result that shows now. A new result is a new object, so it shows. The
  // remount of the editor after a refresh does not call onEdit, so "Tools saved." survives it.
  const [dismissed, setDismissed] = useState<PanelState<E>>(null);
  const shown = pending || state === dismissed ? null : state;
  const hydrated = useHydrated();
  const resultRef = useRef<HTMLDivElement>(null);

  const editorKey = `${view.revision}:${String(view.canManage)}`;
  const canInherit = view.canManage && view.restricted;
  // The editorKey that the question is about, or null when the user asked nothing.
  const [askedFor, setAskedFor] = useState<string | null>(null);
  // True when a refresh closed the question. The user did not close it.
  const [closedByRefresh, setClosedByRefresh] = useState(false);
  // Forget an old question, so it cannot open again when the same editorKey comes back.
  if (askedFor !== null && askedFor !== editorKey) {
    setAskedFor(null);
    setClosedByRefresh(true);
  }
  // A success closes the question. Radix does not call onOpenChange for this close, so clear the
  // question here. A new question dismisses the old success, so this does not clear it.
  const inherited = state !== dismissed && state !== null && state.control === 'inherit' && state.result !== 'unreached' && state.result.ok;
  if (askedFor !== null && inherited) setAskedFor(null);
  const asking = askedFor === editorKey;
  // The result of an inherit shows in the dialog while the dialog is open, else in the panel.
  const inDialog = asking && shown?.control === 'inherit';

  function outcome(current: NonNullable<PanelState<E>>): ReactNode {
    if (current.result === 'unreached') return <FormErrorView presentation="generic" message={TOOLS_COPY.unreached} correlationId={null} />;
    if (!current.result.ok) return renderError(current.result.error);
    return (
      <p role="status" className="text-sm">
        {current.control === 'save' ? TOOLS_COPY.saved : TOOLS_COPY.inherited}
      </p>
    );
  }

  return (
    <section aria-label={TOOLS_COPY.title} data-testid="tool-grant-panel" className="flex flex-col gap-3">
      {heading === undefined ? null : <h3 className="text-base font-medium">{heading}</h3>}
      <div ref={resultRef} tabIndex={-1} data-testid="tool-grant-result">
        {shown === null || inDialog ? null : outcome(shown)}
      </div>
      <ToolGrantEditor
        key={editorKey}
        view={view}
        noun={noun}
        hydrated={hydrated}
        pending={pending}
        dispatch={dispatch}
        onEdit={() => {
          setDismissed(state);
        }}
      />
      <ConfirmDialog
        data-testid="tool-grant-inherit"
        open={asking}
        onOpenChange={(open) => {
          // A new question does not show an old result.
          if (open) setDismissed(state);
          setClosedByRefresh(false);
          setAskedFor(open ? editorKey : null);
        }}
        {...(canInherit
          ? {
              trigger: <Button disabled={pending || !hydrated}>{TOOLS_COPY.inheritAll}</Button>,
            }
          : {})}
        title={TOOLS_COPY.inheritAll}
        description={
          <>
            {TOOLS_COPY.inheritConfirm(noun)}
            {/* The question names the object. The overlay hides the page from a screen reader. */}
            {objectName === undefined ? null : (
              <span dir="auto" className="mt-2 block font-medium wrap-anywhere">
                {objectName}
              </span>
            )}
          </>
        }
        confirmLabel={TOOLS_COPY.inheritConfirmLabel}
        pending={pending}
        error={inDialog ? outcome(shown) : null}
        onConfirm={() => {
          const form = new FormData();
          for (const [name, value] of Object.entries(subjectFields(view))) form.set(name, value);
          startTransition(() => {
            dispatch({ control: 'inherit', form });
          });
        }}
        onCloseAutoFocus={(event) => {
          // The focus goes to the result when "Inherit all" is gone after a success. It also goes
          // there when a refresh closed the dialog, because the result can be out of view.
          if (canInherit && !closedByRefresh) return;
          event.preventDefault();
          resultRef.current?.focus();
        }}
      />
    </section>
  );
}

function pickerItems(view: ToolGrantPanelView, selected: ReadonlySet<string>): ChecklistItem[] {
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
  noun,
  hydrated,
  pending,
  dispatch,
  onEdit,
}: {
  readonly view: ToolGrantPanelView;
  readonly noun: ToolGrantNoun;
  readonly hydrated: boolean;
  readonly pending: boolean;
  readonly dispatch: (command: PanelCommand) => void;
  readonly onEdit: () => void;
}): ReactElement {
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
        <p className="text-sm">{TOOLS_COPY.inherits(noun)}</p>
        <ChecklistPicker items={items} selected={allParents} onSelectedChange={setSelected} label={TOOLS_COPY.title} readOnly emptyMessage={emptyMessage} />
        {view.canManage && hydrated ? (
          <div>
            <Button
              disabled={pending}
              onClick={() => {
                setSelected(allParents);
                setEditing(true);
                onEdit();
              }}
            >
              {TOOLS_COPY.restrict}
            </Button>
          </div>
        ) : null}
      </div>
    );
  }

  return (
    <div className="flex flex-col gap-3">
      {header}
      {view.restricted && view.setByLabel !== null ? (
        <p className="text-muted-foreground text-sm break-all">{TOOLS_COPY.setBy(view.setByLabel, view.setAtLevel, view.updatedAt === null ? null : formatDate(view.updatedAt))}</p>
      ) : null}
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
            <SubmitButton disabled={!hydrated} pending={pending}>
              {TOOLS_COPY.save}
            </SubmitButton>
            {view.restricted ? null : (
              <Button
                disabled={pending}
                onClick={() => {
                  // Back to the read-only list. The next restrict starts again from every parent tool.
                  setSelected(allParents);
                  setEditing(false);
                  onEdit();
                }}
              >
                {TOOLS_COPY.cancel}
              </Button>
            )}
          </div>
        </form>
      )}
    </div>
  );
}
