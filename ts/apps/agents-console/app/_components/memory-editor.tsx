// SPDX-License-Identifier: Apache-2.0
//
// The editor of one memory file, or of a new file (SMA-799 PR 3, Task 8). No hooks and no state: the
// panel owns the state (memory-model.ts) and passes it in, so a test renders it with renderToStaticMarkup.
//
// TEXT. The text of a file is agent text. It is the value of a textarea (a form control, never HTML) or
// the text child of a <pre>. A file that the textarea would change (a CR, or a size over the editor
// limit) has no textarea: it shows in a <pre>. The textarea gets the draft as its value, with no trim and
// no normalization. React escapes a first newline for the server render, and this component mounts only
// after a click, so the browser sets the value by script.
//
// KEYBOARD. Each control is a native button, input or textarea with a label. A button that needs
// JavaScript is disabled before hydration.
import type { ReactElement } from 'react';
import { Input, Label, PRIMARY_BUTTON_CLASS, SECONDARY_BUTTON_CLASS } from '@paigasus/ui';
import { MEMORY_COPY, sizeLine } from './memory-copy';
import { byteLength, editorLimit, isDirty, isEditable, pathLocked, type EditorState, type ViewOnlyReason } from './memory-model';
import { MemoryConflict } from './memory-conflict';
import { MemoryDelete } from './memory-delete';
import { MEMORY_OWNER_ONLY } from './memory-files';
import { ISOLATE, Untrusted } from './untrusted';

export type MemoryEditorProps = {
  readonly state: EditorState;
  readonly hydrated: boolean;
  /** `saveRequest(...) !== null`: the model decides, the button only shows it. */
  readonly canSave: boolean;
  readonly maxFileBytes: number;
  /** A run of the inbox is active: the list says so, or the file said so when it loaded. */
  readonly runActive: boolean;
  /** The caller cannot change the memory now (the agent is archived, or the access changed). The editor then shows plain text and no Save. */
  readonly lock: 'archived' | 'owner-only' | null;
  readonly onType: (text: string) => void;
  readonly onPathType: (path: string) => void;
  readonly onSave: () => void;
  readonly onClose: () => void;
  /** `canLoad(state)`: the model allows the read of the newer file. */
  readonly canLoad: boolean;
  /** The page of the memory tab, for the sign-in link. It holds no path of a file. */
  readonly returnTo: string | null;
  readonly onLoad: () => void;
  readonly onKeep: () => void;
  readonly onUse: () => void;
  /** `deleteRequest(...) !== null`: the model decides, the button only shows it. */
  readonly canDelete: boolean;
  readonly onDelete: () => void;
};

/** The text as plain text in a <pre>. `reason` explains why the editor does not edit a file that it could show. */
function PlainText({ text, reason }: { readonly text: string; readonly reason: ViewOnlyReason | null }): ReactElement {
  return (
    <div className="flex flex-col gap-2">
      {reason === null ? null : (
        <p className="text-sm" data-testid="memory-view-only">
          {reason === 'carriage-return' ? MEMORY_COPY.carriageReturn : MEMORY_COPY.tooLarge}
        </p>
      )}
      {/* A scrollable text must take the focus, so the keyboard can scroll it. */}
      {/* eslint-disable-next-line jsx-a11y/no-noninteractive-tabindex */}
      <pre className="max-h-96 overflow-auto rounded border p-3 text-sm break-words whitespace-pre-wrap" style={ISOLATE} tabIndex={0} aria-label="Text of the file" data-testid="memory-pre">
        {text}
      </pre>
    </div>
  );
}

export function MemoryEditor(props: MemoryEditorProps): ReactElement {
  const { state } = props;
  const limit = editorLimit(props.maxFileBytes);
  const used = byteLength(state.draft);
  const busy = state.phase !== 'idle';
  const deleting = state.phase === 'deleting';
  const isNew = state.kind === 'new';
  const editable = isEditable(state);
  const locked = props.lock !== null;
  // A file is loaded when it has a version, or when a save made the state stale. A failed read has neither,
  // so it shows no file text and no reason.
  const loaded = state.kind === 'file' && state.phase !== 'loading' && (state.version !== null || state.stale);
  return (
    <section aria-labelledby="memory-editor-title" className="flex flex-col gap-3 rounded border p-4" data-testid="memory-editor" data-kind={state.kind} data-phase={state.phase}>
      <h3 id="memory-editor-title" className="text-base font-semibold break-all" tabIndex={-1}>
        {isNew ? MEMORY_COPY.newFile : <Untrusted>{state.path}</Untrusted>}
      </h3>
      {locked ? (
        <p className="text-sm" data-testid="memory-locked">
          {props.lock === 'archived' ? MEMORY_COPY.archived : MEMORY_OWNER_ONLY}
        </p>
      ) : null}
      {isNew && locked ? (
        <p className="text-sm break-all" data-testid="memory-locked-path">
          {MEMORY_COPY.pathLabel}: <Untrusted>{state.path}</Untrusted>
        </p>
      ) : null}
      {isNew && !locked ? (
        <div className="flex flex-col gap-1.5">
          <Label htmlFor="memory-path">{MEMORY_COPY.pathLabel}</Label>
          <Input
            id="memory-path"
            name="memory-path"
            value={state.path}
            disabled={busy || pathLocked(state)}
            spellCheck={false}
            autoCapitalize="off"
            autoComplete="off"
            aria-describedby="memory-path-note memory-path-rules"
            data-testid="memory-path-input"
            onChange={(event) => {
              props.onPathType(event.currentTarget.value);
            }}
          />
          <p id="memory-path-note" className="text-sm" data-testid="memory-path-note">
            {MEMORY_COPY.pathNote}
          </p>
          <p id="memory-path-rules" className="text-muted-foreground text-sm" data-testid="memory-path-rules">
            {MEMORY_COPY.pathRules}
          </p>
        </div>
      ) : null}
      {state.phase === 'loading' ? (
        <p className="text-sm" data-testid="memory-loading">
          {MEMORY_COPY.loading}
        </p>
      ) : editable && !locked ? (
        <>
          {props.runActive ? (
            <p className="text-sm" data-testid="memory-run-warning">
              {MEMORY_COPY.runActive}
            </p>
          ) : null}
          <div className="flex flex-col gap-1.5">
            <Label htmlFor="memory-text">{MEMORY_COPY.textLabel}</Label>
            <textarea
              id="memory-text"
              name="memory-text"
              className="border-input bg-background text-foreground min-h-48 w-full rounded border p-2 font-mono text-sm"
              value={state.draft}
              spellCheck={false}
              autoCapitalize="off"
              autoComplete="off"
              aria-describedby="memory-size"
              data-testid="memory-textarea"
              onChange={(event) => {
                props.onType(event.currentTarget.value);
              }}
            />
            <p id="memory-size" className="text-sm" data-testid="memory-size" data-over={used > limit ? 'true' : undefined}>
              {sizeLine(used, limit)}
              {used > limit ? ` ${MEMORY_COPY.overLimit}` : ''}
            </p>
          </div>
          <p className="text-muted-foreground text-sm" data-testid="memory-leave-note">
            {MEMORY_COPY.leavePage}
          </p>
        </>
      ) : isNew || loaded ? (
        <PlainText text={editable ? state.draft : state.base} reason={editable ? null : state.viewOnly} />
      ) : null}
      <MemoryConflict state={state} hydrated={props.hydrated} canLoad={props.canLoad} returnTo={props.returnTo} onLoad={props.onLoad} onKeep={props.onKeep} onUse={props.onUse} />
      <div className="flex gap-2">
        {!editable || locked ? null : (
          // aria-disabled, not disabled, after hydration: a focused button keeps the focus while a save runs.
          // The panel ignores a click when `saveRequest` gives null.
          <button
            type="button"
            className={`${PRIMARY_BUTTON_CLASS} aria-disabled:opacity-50`}
            disabled={!props.hydrated}
            aria-disabled={props.hydrated && !props.canSave ? true : undefined}
            onClick={props.onSave}
            data-testid="memory-save"
          >
            {state.phase === 'saving' ? MEMORY_COPY.saving : MEMORY_COPY.save}
          </button>
        )}
        {locked || state.kind !== 'file' || state.version === null ? null : (
          <MemoryDelete path={state.path} runActive={props.runActive} dirty={isDirty(state)} hydrated={props.hydrated} enabled={props.canDelete} deleting={deleting} onConfirm={props.onDelete} />
        )}
        <button type="button" className={SECONDARY_BUTTON_CLASS} disabled={!props.hydrated || state.phase === 'saving' || deleting} onClick={props.onClose} data-testid="memory-close">
          {MEMORY_COPY.close}
        </button>
      </div>
    </section>
  );
}
