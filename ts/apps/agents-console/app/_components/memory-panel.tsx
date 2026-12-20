// SPDX-License-Identifier: Apache-2.0
'use client';

// The Memory tab of an inbox for a caller who may edit (SMA-799 PR 3, Task 8). The page gives the
// server-rendered list. The panel holds the list and the editor state (memory-model.ts), calls the four
// Server Actions, and reads the list again after a save.
//
// THE DRAFT. The draft lives in the reducer. A refresh of the list changes only the list. An answer for
// another open, a failure and a late answer never replace the draft.
//
// NO PATH IN A URL. A file has a button. The path goes only into the argument of an action. There is no
// link, no history entry, no storage and no query.
//
// A click on another tab of the page is a client navigation: it loses the draft, and the note under the
// editor says so. `beforeunload` protects a document load (a reload, a close, an organization switch).
// Opening another file and closing the editor ask first.
//
// A call that throws is an unknown result for a write and `unavailable` for a read, as in the replay
// button. Task 9 gives each failure its own text and flow.
import { useEffect, useReducer, useRef, useState, type ReactElement } from 'react';
import { SECONDARY_BUTTON_CLASS } from '@paigasus/ui';
import { getMemoryFileAction, listMemoryFilesAction, putMemoryFileAction } from '../(console)/orgs/[org]/inboxes/[inbox]/actions';
import type { MemoryFileResult, MemoryPutResult, MemoryWrite } from '../(console)/orgs/[org]/inboxes/[inbox]/memory-state';
import type { MemoryListView } from '../../lib/operator-view';
import { MEMORY_COPY } from './memory-copy';
import { MemoryEditor } from './memory-editor';
import { MemoryFiles } from './memory-files';
import { CLOSED_EDITOR, isDirty, memoryReducer, saveRequest, type EditorNotice } from './memory-model';
import { useHydrated } from './use-hydrated';

async function putOrUnknown(input: MemoryWrite): Promise<MemoryPutResult> {
  try {
    return await putMemoryFileAction(input);
  } catch {
    // The host may have written the file before the answer got lost.
    return { kind: 'unknown-result', correlationId: null };
  }
}

async function getOrUnavailable(inboxPrn: string, path: string): Promise<MemoryFileResult> {
  try {
    return await getMemoryFileAction(inboxPrn, path);
  } catch {
    return { kind: 'unavailable', correlationId: null };
  }
}

const POLITE: Partial<Record<NonNullable<EditorNotice>, string>> = {
  saved: MEMORY_COPY.saved,
  'saved-unopened': MEMORY_COPY.savedUnopened,
};
const ASSERTIVE: Partial<Record<NonNullable<EditorNotice>, string>> = {
  'not-saved': MEMORY_COPY.notSaved,
  'changed-again': MEMORY_COPY.changedAgain,
  'open-failed': MEMORY_COPY.openFailed,
};

export type MemoryPanelProps = {
  readonly inboxPrn: string;
  /** The list of this render, or null when the list failed. The panel then keeps the last list and an open editor. */
  readonly initial: MemoryListView | null;
  /** The section error of this render, shown in place of the list. Null when the list is there. */
  readonly error: ReactElement | null;
  readonly archived: boolean;
  /** This page. Task 9 uses it for the sign-in link. */
  readonly returnTo: string;
};

const NO_LIST: MemoryListView = { files: [], canEdit: false, runActive: false, maxFileBytes: 0 };

export function MemoryPanel({ inboxPrn, initial, error, archived }: MemoryPanelProps): ReactElement {
  const hydrated = useHydrated();
  const [list, setList] = useState(initial);
  // The page renders again with a new list, run state and limit: take them. The editor and its draft
  // stay as they are (set during render, as React documents).
  const [seen, setSeen] = useState(initial);
  const [listFailed, setListFailed] = useState(false);
  if (seen !== initial) {
    setSeen(initial);
    // A failed list keeps the last list, so an open draft keeps its limit and its access.
    if (initial !== null) setList(initial);
    setListFailed(false);
  }
  const view = list ?? NO_LIST;
  const [state, dispatch] = useReducer(memoryReducer, CLOSED_EDITOR);
  const writingRef = useRef(false);
  const rootRef = useRef<HTMLDivElement>(null);
  const newButtonRef = useRef<HTMLButtonElement>(null);
  const focusedRef = useRef(0);

  // The read of an open file. An answer counts only for the open that asked, and only while it loads.
  const { phase, openNumber, path } = state;
  useEffect(() => {
    if (phase !== 'loading') return undefined;
    let live = true;
    void getOrUnavailable(inboxPrn, path).then((result) => {
      if (live) dispatch({ type: 'answered', openNumber, answer: { kind: 'read', result } });
    });
    return () => {
      live = false;
    };
  }, [phase, openNumber, path, inboxPrn]);

  // A document load (reload, close, a link to another zone) asks first while text is not saved.
  const protect = isDirty(state) || phase === 'saving';
  useEffect(() => {
    if (!protect) return undefined;
    const guard = (event: BeforeUnloadEvent): void => {
      event.preventDefault();
    };
    window.addEventListener('beforeunload', guard);
    return () => {
      window.removeEventListener('beforeunload', guard);
    };
  }, [protect]);

  // Focus: into the editor once per open, and back to "New file" when it closes.
  useEffect(() => {
    if (openNumber === 0 || focusedRef.current === openNumber) return;
    if (state.kind === 'closed') {
      focusedRef.current = openNumber;
      // "New file" does not exist for a locked panel: the focus goes to the first file button, or to the panel.
      (newButtonRef.current ?? rootRef.current?.querySelector<HTMLElement>('[data-testid="memory-open"]') ?? rootRef.current)?.focus();
    } else if (phase === 'idle') {
      focusedRef.current = openNumber;
      const target = rootRef.current?.querySelector<HTMLElement>('#memory-path, #memory-text') ?? rootRef.current?.querySelector<HTMLElement>('#memory-editor-title');
      target?.focus();
    }
  }, [openNumber, phase, state.kind]);

  const request = saveRequest(state, inboxPrn, view.maxFileBytes);
  const mayLeave = (): boolean => !isDirty(state) || window.confirm(MEMORY_COPY.confirmDiscard);

  const refresh = async (): Promise<void> => {
    try {
      const result = await listMemoryFilesAction(inboxPrn);
      if (result.kind === 'ok') {
        setList(result.list);
        setListFailed(false);
      } else {
        setListFailed(true);
      }
    } catch {
      // The old list stays. The editor state is not touched.
      setListFailed(true);
    }
  };

  const save = (): void => {
    if (request === null || writingRef.current) return;
    writingRef.current = true;
    const sentNumber = state.openNumber;
    dispatch({ type: 'sent', openNumber: sentNumber, content: request.content });
    void putOrUnknown(request).then((result) => {
      writingRef.current = false;
      dispatch({ type: 'answered', openNumber: sentNumber, answer: { kind: 'write', result } });
      if (result.kind === 'saved') void refresh();
    });
  };

  const busy = phase === 'saving';
  // The archive and the access can change when the page renders again. An open draft then stays visible as
  // plain text with no Save, so the user can copy it.
  const lock = archived ? 'archived' : view.canEdit ? null : 'owner-only';
  return (
    <div ref={rootRef} tabIndex={-1} className="flex flex-col gap-4 outline-none" data-testid="memory-panel">
      {lock === null ? (
        <div>
          <button
            ref={newButtonRef}
            type="button"
            className={SECONDARY_BUTTON_CLASS}
            disabled={!hydrated || busy}
            data-testid="memory-new"
            onClick={() => {
              if (mayLeave()) dispatch({ type: 'opened', target: { kind: 'new' } });
            }}
          >
            {MEMORY_COPY.newFile}
          </button>
        </div>
      ) : null}
      {lock === 'archived' && state.kind === 'closed' ? (
        <p className="text-sm" data-testid="memory-archived">
          {MEMORY_COPY.archived}
        </p>
      ) : null}
      {state.kind === 'closed' ? null : (
        <MemoryEditor
          state={state}
          hydrated={hydrated}
          canSave={request !== null}
          maxFileBytes={view.maxFileBytes}
          runActive={view.runActive || state.runActive}
          lock={lock}
          onType={(text) => {
            dispatch({ type: 'typed', text });
          }}
          onPathType={(next) => {
            dispatch({ type: 'path-typed', path: next });
          }}
          onSave={save}
          onClose={() => {
            if (mayLeave()) dispatch({ type: 'closed' });
          }}
        />
      )}
      {/* Both regions are always mounted, so a screen reader announces the text that comes into them. */}
      <div role="status" aria-live="polite" className="text-sm" data-testid="memory-status">
        {state.notice === null ? null : (POLITE[state.notice] ?? null)}
        {listFailed ? <p data-testid="memory-list-failed">{MEMORY_COPY.listFailed}</p> : null}
      </div>
      <div aria-live="assertive" className="text-sm" data-testid="memory-failure-region">
        {state.notice === null ? null : (ASSERTIVE[state.notice] ?? null)}
      </div>
      {error !== null ? (
        error
      ) : (
        <MemoryFiles
          list={view}
          {...(view.canEdit
            ? {
                open: {
                  enabled: hydrated && !busy,
                  current: state.kind === 'file' ? state.path : null,
                  onOpen: (next: string) => {
                    if (mayLeave()) dispatch({ type: 'opened', target: { kind: 'file', path: next } });
                  },
                },
              }
            : {})}
        />
      )}
    </div>
  );
}
