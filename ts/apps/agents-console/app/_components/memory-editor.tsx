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
import { byteLength, editorLimit, isEditable, viewOnlyReason, type EditorState } from './memory-model';
import { ISOLATE, Untrusted } from './untrusted';

export type MemoryEditorProps = {
  readonly state: EditorState;
  readonly hydrated: boolean;
  /** `saveRequest(...) !== null`: the model decides, the button only shows it. */
  readonly canSave: boolean;
  readonly maxFileBytes: number;
  /** A run of the inbox is active: the list says so, or the file said so when it loaded. */
  readonly runActive: boolean;
  readonly onType: (text: string) => void;
  readonly onPathType: (path: string) => void;
  readonly onSave: () => void;
  readonly onClose: () => void;
};

function ViewOnly({ state }: { readonly state: EditorState }): ReactElement {
  const reason = viewOnlyReason(state.base);
  return (
    <div className="flex flex-col gap-2">
      <p className="text-sm" data-testid="memory-view-only">
        {reason === 'carriage-return' ? MEMORY_COPY.carriageReturn : MEMORY_COPY.tooLarge}
      </p>
      {/* A scrollable text must take the focus, so the keyboard can scroll it. */}
      {/* eslint-disable-next-line jsx-a11y/no-noninteractive-tabindex */}
      <pre className="max-h-96 overflow-auto rounded border p-3 text-sm break-words whitespace-pre-wrap" style={ISOLATE} tabIndex={0} aria-label="Text of the file" data-testid="memory-pre">
        {state.base}
      </pre>
    </div>
  );
}

export function MemoryEditor(props: MemoryEditorProps): ReactElement {
  const { state } = props;
  const limit = editorLimit(props.maxFileBytes);
  const used = byteLength(state.draft);
  const busy = state.phase !== 'idle';
  const isNew = state.kind === 'new';
  return (
    <section aria-labelledby="memory-editor-title" className="flex flex-col gap-3 rounded border p-4" data-testid="memory-editor" data-kind={state.kind} data-phase={state.phase}>
      <h3 id="memory-editor-title" className="text-base font-semibold break-all" tabIndex={-1}>
        {isNew ? MEMORY_COPY.newFile : <Untrusted>{state.path}</Untrusted>}
      </h3>
      {isNew ? (
        <div className="flex flex-col gap-1.5">
          <Label htmlFor="memory-path">{MEMORY_COPY.pathLabel}</Label>
          <Input
            id="memory-path"
            name="memory-path"
            value={state.path}
            disabled={busy}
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
      ) : isEditable(state) ? (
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
              readOnly={state.phase === 'saving'}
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
        </>
      ) : state.kind === 'file' ? (
        <ViewOnly state={state} />
      ) : null}
      <p className="text-muted-foreground text-sm" data-testid="memory-leave-note">
        {MEMORY_COPY.leavePage}
      </p>
      <div className="flex gap-2">
        {!isEditable(state) ? null : (
          <button type="button" className={PRIMARY_BUTTON_CLASS} disabled={!props.hydrated || !props.canSave} onClick={props.onSave} data-testid="memory-save">
            {state.phase === 'saving' ? MEMORY_COPY.saving : MEMORY_COPY.save}
          </button>
        )}
        <button type="button" className={SECONDARY_BUTTON_CLASS} disabled={!props.hydrated || state.phase === 'saving'} onClick={props.onClose} data-testid="memory-close">
          {MEMORY_COPY.close}
        </button>
      </div>
    </section>
  );
}
