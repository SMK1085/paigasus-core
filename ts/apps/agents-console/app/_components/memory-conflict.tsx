// SPDX-License-Identifier: Apache-2.0

// The actions of a conflict or a lost answer (SMA-799 PR 3, Task 9). No hooks and no state: the panel
// owns the state (memory-model.ts) and passes it in, so a test renders it with renderToStaticMarkup.
//
// The text of the failure is in the live regions of the panel. This part holds what the user can do:
//  - "Load the newer text" (or "Load the file" after a lost answer) reads the file. It writes nothing.
//  - The newer text shows next to the draft as plain text, with two choices. Neither one writes.
//  - A session end has a link to sign in again, in a new tab. The link holds no path and no text.
import type { ReactElement } from 'react';
import { SECONDARY_BUTTON_CLASS } from '@paigasus/ui';
import { CorrelationReference, SignInAgain } from './error-reference';
import { MEMORY_COPY, needsSignIn, problemText } from './memory-copy';
import { viewOnlyReason, waitsForWrite, type EditorNotice, type EditorState } from './memory-model';
import { ISOLATE } from './untrusted';

export type MemoryConflictProps = {
  readonly state: EditorState;
  readonly hydrated: boolean;
  /** `canLoad(state)`: the model decides. */
  readonly canLoad: boolean;
  readonly returnTo: string | null;
  readonly onLoad: () => void;
  readonly onKeep: () => void;
  readonly onUse: () => void;
};

export function MemoryConflict(props: MemoryConflictProps): ReactElement | null {
  const { state } = props;
  const problem = state.problem;
  const compare = state.compare;
  const showSignIn = needsSignIn(problem) || needsSignIn(state.readProblem);
  const showLoad = compare === null && (props.canLoad || state.reading);
  // A save or a delete that failed with `unavailable` has a reference and no action. The reference must show.
  const reference = problem?.correlationId ?? state.readProblem?.correlationId ?? null;
  if (!showSignIn && !showLoad && compare === null && state.readProblem === null && reference === null) return null;
  // After a conflict or a stale save the button says "newer text". After a lost answer it says "file".
  const loadLabel = problem?.kind === 'unknown-result' || state.notice === 'saved-unread' ? MEMORY_COPY.loadFile : MEMORY_COPY.loadNewer;
  const newer = compare?.newer ?? null;
  // A view-only file never becomes editable by "Keep my text" (D9, D11). For a missing file the user closes the editor.
  const canKeep = state.viewOnly === null;
  const hint = newer === null ? (canKeep ? MEMORY_COPY.compareHintKeepOnly : MEMORY_COPY.compareHintNone) : canKeep ? MEMORY_COPY.compareHintBoth : MEMORY_COPY.compareHintUseOnly;
  const newerReason = newer === null ? null : viewOnlyReason(newer.content);
  return (
    <div className="flex flex-col gap-3" data-testid="memory-conflict">
      {showLoad ? (
        <div>
          {/* aria-disabled, not disabled: the focused button keeps the focus while the read runs. */}
          <button
            type="button"
            id="memory-load"
            className={`${SECONDARY_BUTTON_CLASS} aria-disabled:opacity-50`}
            disabled={!props.hydrated}
            aria-disabled={props.hydrated && (!props.canLoad || state.reading) ? true : undefined}
            onClick={props.onLoad}
            data-testid="memory-load"
          >
            {loadLabel}
          </button>
        </div>
      ) : null}
      {showSignIn ? <SignInAgain returnTo={props.returnTo} newTab /> : null}
      <CorrelationReference id={reference} />
      {compare === null ? null : (
        <section aria-labelledby="memory-compare-title" className="flex flex-col gap-2 rounded border p-3" data-testid="memory-compare">
          <h4 id="memory-compare-title" tabIndex={-1} className="text-sm font-semibold">
            {MEMORY_COPY.compareTitle}
          </h4>
          {newer === null ? (
            <p className="text-sm" data-testid="memory-compare-none">
              {MEMORY_COPY.compareNone}
            </p>
          ) : (
            <>
              {newerReason === null ? null : (
                <p className="text-sm" data-testid="memory-compare-view-only">
                  {MEMORY_COPY.newerViewOnly}
                </p>
              )}
              {/* A scrollable text must take the focus, so the keyboard can scroll it. */}
              {/* eslint-disable jsx-a11y/no-noninteractive-tabindex */}
              <pre
                className="max-h-72 overflow-auto rounded border p-3 text-sm break-words whitespace-pre-wrap"
                style={ISOLATE}
                tabIndex={0}
                aria-label={MEMORY_COPY.compareTitle}
                data-testid="memory-compare-text"
              >
                {newer.content}
              </pre>
              {/* eslint-enable jsx-a11y/no-noninteractive-tabindex */}
            </>
          )}
          <p className="text-muted-foreground text-sm" data-testid="memory-compare-hint">
            {hint}
          </p>
          <div className="flex gap-2">
            {canKeep ? (
              <button type="button" className={SECONDARY_BUTTON_CLASS} disabled={!props.hydrated} onClick={props.onKeep} data-testid="memory-keep">
                {MEMORY_COPY.keepMine}
              </button>
            ) : null}
            {newer === null ? null : (
              <button type="button" className={SECONDARY_BUTTON_CLASS} disabled={!props.hydrated} onClick={props.onUse} data-testid="memory-use">
                {MEMORY_COPY.useNewer}
              </button>
            )}
          </div>
        </section>
      )}
    </div>
  );
}

const POLITE: Partial<Record<NonNullable<EditorNotice>, string>> = {
  saved: MEMORY_COPY.saved,
  'saved-unopened': MEMORY_COPY.savedUnopened,
  'saved-unread': MEMORY_COPY.savedUnread,
  'deleted-text-kept': MEMORY_COPY.deletedTextKept,
  'saved-equal': MEMORY_COPY.savedEqual,
  unchanged: MEMORY_COPY.unchanged,
  deleted: MEMORY_COPY.deleted,
  'delete-not-done': MEMORY_COPY.deleteNotDone,
};
const ASSERTIVE: Partial<Record<NonNullable<EditorNotice>, string>> = {
  'changed-again': MEMORY_COPY.changedAgain,
};

/**
 * The two live regions. They are ALWAYS mounted, also with no text, so a screen reader announces the
 * text that comes into them. A calm result goes to the polite region. A failure goes to the assertive
 * region. The texts are fixed: no text comes from the agent host, and none holds a path or a content.
 */
export function MemoryRegions({ state, listFailed }: { readonly state: EditorState; readonly listFailed: boolean }): ReactElement {
  return (
    <>
      <div role="status" aria-live="polite" className="text-sm" data-testid="memory-status">
        {state.notice === null ? null : (POLITE[state.notice] ?? null)}
        {listFailed ? <p data-testid="memory-list-failed">{MEMORY_COPY.listFailed}</p> : null}
        {waitsForWrite(state) ? <p data-testid="memory-waits">{MEMORY_COPY.waitsForWrite}</p> : null}
      </div>
      <div aria-live="assertive" className="flex flex-col gap-1 text-sm" data-testid="memory-failure-region">
        {state.notice === null ? null : (ASSERTIVE[state.notice] ?? null)}
        {state.problem === null ? null : (
          <p data-testid="memory-problem" data-problem={state.problem.kind} data-op={state.problem.op}>
            {problemText(state.problem)}
          </p>
        )}
        {state.readProblem === null ? null : (
          <p data-testid="memory-read-problem" data-problem={state.readProblem.kind}>
            {problemText(state.readProblem)}
          </p>
        )}
      </div>
    </>
  );
}
