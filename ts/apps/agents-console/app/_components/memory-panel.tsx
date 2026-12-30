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
// editor says so. `beforeunload` protects a document load (a reload, a close, an organization switch); it
// is the only dialog of the browser. Opening another file and closing the editor ask first, in a dialog of
// the console. A delete asks in a dialog too, and that dialog stays until the answer is there.
//
// A call that throws is an unknown result for a write and `unavailable` for a read (memory-calls.ts).
//
// CONFLICT AND LOST ANSWERS (Task 9). After a conflict or a lost answer no write goes out until the user
// has loaded the file and chosen "Keep my text" or "Use the newer text". Neither choice writes. A write
// that has no answer after 20 seconds shows the text of an unknown result, and its late answer still
// counts, unless the user has loaded the file since. Each write has a number, so the late answer of an
// old write never changes the state of a newer one.
import { useCallback, useEffect, useReducer, useRef, useState, type ReactElement } from 'react';
import { Button, ConfirmDialog, useHydrated, useToast } from '@paigasus/ui';
import type { MemoryListView } from '../../lib/operator-view';
import { CorrelationReference, SignInAgain } from './error-reference';
import { memoryCalls, type MemoryActions } from './memory-calls';
import { MEMORY_COPY, needsSignIn, problemText } from './memory-copy';
import { MemoryDeleteDialog } from './memory-delete';
import { MemoryRegions } from './memory-conflict';
import { MemoryEditor } from './memory-editor';
import { MemoryFiles } from './memory-files';
import { canLoad, chooseFocus, CLOSED_EDITOR, isEditable, deleteRequest, isDirty, listConfirmsDelete, loadTarget, memoryReducer, newDeleteAnnouncer, saveRequest } from './memory-model';
import { startPendingGuard, type GuardEnv } from './pending-guard';
import { isolated } from './untrusted';

// The timer functions of the browser, in a module constant: the effect below then has no object to rebuild.
const browserEnv: GuardEnv = {
  setTimeout: (callback, ms) => window.setTimeout(callback, ms),
  clearTimeout: (handle) => {
    window.clearTimeout(handle as number);
  },
};

export type MemoryPanelProps = {
  /**
   * The Server Actions of the panel. The server page passes them. A client module never imports an
   * action: its id would go into a static chunk, and each build would get other chunk names (SMA-976).
   */
  readonly actions: MemoryActions;
  readonly inboxPrn: string;
  /** The list of this render, or null when the list failed. The panel then keeps the last list and an open editor. */
  readonly initial: MemoryListView | null;
  /** The section error of this render, shown in place of the list. Null when the list is there. */
  readonly error: ReactElement | null;
  readonly archived: boolean;
  /** This page, for the sign-in link. It holds no path of a file. */
  readonly returnTo: string;
};

const NO_LIST: MemoryListView = { files: [], canEdit: false, runActive: false, maxFileBytes: 0 };

export function MemoryPanel({ actions, inboxPrn, initial, error, archived, returnTo }: MemoryPanelProps): ReactElement {
  const hydrated = useHydrated();
  // The calls of the first render. A new render of the page sends the same actions as new objects, and a
  // new value here would run the read effects below again.
  const [{ deleteCall, getCall, listCall, putCall }] = useState(() => memoryCalls(actions));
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
  // Stops a second click in the same moment. The state stops every later click.
  const clickedRef = useRef(false);
  const writeSeqRef = useRef(0);
  const rootRef = useRef<HTMLDivElement>(null);
  const newButtonRef = useRef<HTMLButtonElement>(null);
  const focusedRef = useRef(0);
  const hadCompareRef = useRef(false);
  const wasDeletingRef = useRef(false);
  const wasReadingRef = useRef(false);
  const toast = useToast();
  // The question before a draft is left. `next` is what the user asked for.
  const [leaving, setLeaving] = useState(false);
  const leaveRef = useRef<{ next: () => void; discard: boolean } | null>(null);
  // The delete dialog. The path stays while the dialog closes, so its text does not change. `sent` is the
  // write number of the delete that this dialog sent: only the answer of that write may close it.
  const [removing, setRemoving] = useState<{ readonly open: boolean; readonly path: string; readonly sent: number | null }>({ open: false, path: '', sent: null });
  const deletedRef = useRef(false);
  /** The write number of the last delete. No other write goes out while its answer is lost. */
  const deleteWriteRef = useRef(0);
  const [firstNews] = useState(newDeleteAnnouncer);
  /** The open number of the editor now, for an answer that arrives later. */
  const openNumberRef = useRef(0);
  useEffect(() => {
    clickedRef.current = false;
    openNumberRef.current = state.openNumber;
  });

  const refresh = useCallback(async (): Promise<void> => {
    const result = await listCall(inboxPrn);
    if (result.kind === 'ok') {
      setList(result.list);
      setListFailed(false);
    } else {
      // The old list stays. The editor state is not touched.
      setListFailed(true);
    }
  }, [inboxPrn, listCall]);

  // The read of an open file. An answer counts only for the open that asked, and only while it loads.
  const { phase, openNumber, path, reading } = state;
  useEffect(() => {
    if (phase !== 'loading') return undefined;
    let live = true;
    void getCall(inboxPrn, path).then((result) => {
      if (!live) return;
      dispatch({ type: 'answered', openNumber, answer: { kind: 'read', result } });
      // A file that does not exist any more is also gone from the list.
      if (result.kind === 'not-found') void refresh();
    });
    return () => {
      live = false;
    };
  }, [phase, openNumber, path, inboxPrn, refresh, getCall]);

  // The read after a conflict or a lost answer. It writes nothing. After a lost delete it reads the list.
  const target = loadTarget(state);
  useEffect(() => {
    if (!reading) return undefined;
    let live = true;
    if (target === 'list') {
      void listCall(inboxPrn).then((result) => {
        if (!live) return;
        // The list is the newest list of the files. The visible list takes it too.
        if (result.kind === 'ok') {
          setList(result.list);
          setListFailed(false);
        }
        dispatch({ type: 'answered', openNumber, answer: { kind: 'list', result } });
        // The list is the only confirmation of a delete with a lost answer.
        if (listConfirmsDelete(result, path) && firstNews(deleteWriteRef.current)) toast(MEMORY_COPY.deleted);
      });
    } else {
      void getCall(inboxPrn, path).then((result) => {
        if (live) dispatch({ type: 'answered', openNumber, answer: { kind: 'compare', result } });
      });
    }
    return () => {
      live = false;
    };
  }, [reading, target, openNumber, path, inboxPrn, listCall, getCall, firstNews, toast]);

  // A write with no answer after 20 seconds: say that the result is not known. The answer still counts.
  const inflightNumber = state.inflight?.writeNumber ?? 0;
  useEffect(() => {
    if (phase !== 'saving' && phase !== 'deleting') return undefined;
    return startPendingGuard(() => {
      dispatch({ type: 'slow', openNumber, writeNumber: inflightNumber });
    }, browserEnv);
  }, [phase, openNumber, inflightNumber]);

  // A document load (reload, close, a link to another zone) asks first while text is not saved, or while
  // a write has no answer.
  const protect = isDirty(state) || state.inflight !== null;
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

  // Focus: into the editor once per open, and back to the list when it closes. `chooseFocus` decides.
  const editable = isEditable(state);
  const { kind, notice } = state;
  const statePath = state.path;
  useEffect(() => {
    const root = rootRef.current;
    const active = document.activeElement;
    const inField = root !== null && active !== null && root.contains(active) && (active.tagName === 'TEXTAREA' || active.tagName === 'INPUT');
    const choice = chooseFocus({ openNumber, focusedNumber: focusedRef.current, kind, phase, path: statePath, notice, editable, inField });
    if (choice === 'none') return;
    focusedRef.current = openNumber;
    if (choice === 'skip' || root === null) return;
    const byId = (id: string): HTMLElement | null => root.querySelector<HTMLElement>(id);
    const target: HTMLElement | null =
      choice === 'list'
        ? (byId('#memory-list') ?? newButtonRef.current ?? root)
        : choice === 'new-button'
          ? (newButtonRef.current ?? byId('[data-testid="memory-open"]') ?? root)
          : choice === 'path'
            ? (byId('#memory-path') ?? byId('#memory-text'))
            : choice === 'text'
              ? (byId('#memory-text') ?? byId('#memory-editor-title'))
              : byId('#memory-editor-title');
    target?.focus();
  }, [openNumber, phase, kind, notice, statePath, editable]);

  // Focus after a comparison: the button that the user pressed goes away, so the focus must not be lost.
  // The rule for the move is below: a text field that has the focus keeps it.
  // A comparison that appears gets the focus. After a choice, or after a read that gives no comparison, the
  // focus goes to the text, or stays on the button while the button is still there.
  const hasCompare = state.compare !== null;
  useEffect(() => {
    const had = hadCompareRef.current;
    const wasReading = wasReadingRef.current;
    const wasDeleting = wasDeletingRef.current;
    hadCompareRef.current = hasCompare;
    wasReadingRef.current = reading;
    wasDeletingRef.current = phase === 'deleting';
    if (state.kind === 'closed' || phase !== 'idle') return;
    const root = rootRef.current;
    const text = root?.querySelector<HTMLElement>('#memory-text') ?? root?.querySelector<HTMLElement>('#memory-editor-title');
    // An answer never takes the focus from a field while the user types. The focus moves only when the
    // focused element is gone (the focus is on the body) or the user pressed a button of the panel.
    const active = document.activeElement;
    const mayMove = active === null || active === document.body || (root !== null && root.contains(active) && active.tagName === 'BUTTON');
    if (!mayMove) return;
    if (wasDeleting) {
      // A delete that failed: the dialog is closed. The focus goes to the next step, or to the button.
      (root?.querySelector<HTMLElement>('#memory-load') ?? root?.querySelector<HTMLElement>('[data-testid="memory-delete"]') ?? text)?.focus();
    } else if (hasCompare && !had) {
      root?.querySelector<HTMLElement>('#memory-compare-title')?.focus();
    } else if (had && !hasCompare) {
      text?.focus();
    } else if (wasReading && !reading && !hasCompare) {
      (root?.querySelector<HTMLElement>('#memory-load') ?? text)?.focus();
    }
  }, [hasCompare, reading, phase, state.kind]);

  const request = saveRequest(state, inboxPrn, view.maxFileBytes);
  const removal = deleteRequest(state, inboxPrn);
  const leave = (next: () => void): void => {
    if (!isDirty(state)) {
      next();
      return;
    }
    leaveRef.current = { next, discard: false };
    setLeaving(true);
  };
  // `next` runs when the dialog is gone, so its focus trap cannot take the focus back from the panel.
  const leaveClosed = (event: Event): void => {
    const asked = leaveRef.current;
    leaveRef.current = null;
    // "Keep editing": the dialog gives the focus back to the control that asked.
    if (asked === null || !asked.discard) return;
    event.preventDefault();
    asked.next();
  };
  const deleteClosed = (event: Event): void => {
    event.preventDefault();
    const byId = (id: string): HTMLElement | null => rootRef.current?.querySelector<HTMLElement>(id) ?? null;
    const target = deletedRef.current
      ? (byId('#memory-list') ?? newButtonRef.current)
      : (byId('#memory-load') ?? byId('[data-testid="memory-delete"]') ?? byId('#memory-text') ?? byId('#memory-editor-title'));
    target?.focus();
  };

  const settled = (result: { readonly kind: string }): boolean => result.kind === 'saved' || result.kind === 'deleted' || result.kind === 'conflict' || result.kind === 'unknown-result';

  const save = (): void => {
    if (request === null || clickedRef.current) return;
    clickedRef.current = true;
    const writeNumber = ++writeSeqRef.current;
    const sentNumber = state.openNumber;
    dispatch({ type: 'sent', openNumber: sentNumber, writeNumber, content: request.content });
    void putCall(request).then((result) => {
      dispatch({ type: 'answered', openNumber: sentNumber, answer: { kind: 'write', writeNumber, result } });
      if (settled(result)) void refresh();
    });
  };

  const remove = (): void => {
    if (removal === null || clickedRef.current) return;
    clickedRef.current = true;
    const writeNumber = ++writeSeqRef.current;
    const sentNumber = state.openNumber;
    deleteWriteRef.current = writeNumber;
    dispatch({ type: 'delete-sent', openNumber: sentNumber, writeNumber });
    setRemoving((previous) => ({ ...previous, sent: writeNumber }));
    void deleteCall(removal).then((result) => {
      dispatch({ type: 'answered', openNumber: sentNumber, answer: { kind: 'delete', writeNumber, result } });
      // The toast is called here, where the answer arrives, and not in an effect.
      if (result.kind === 'deleted') {
        // The user can be in another file now. Then the message names the deleted file, and the focus stays.
        const current = openNumberRef.current === sentNumber;
        if (current) deletedRef.current = true;
        if (firstNews(writeNumber)) toast(current ? MEMORY_COPY.deleted : MEMORY_COPY.deletedNamed(isolated(removal.path)));
      }
      // A conflict closes the dialog: the panel shows what to do next, and a second confirm must not go out.
      // The dialog of another delete stays open.
      if (result.kind === 'deleted' || result.kind === 'conflict') setRemoving((previous) => (previous.sent === writeNumber ? { ...previous, open: false } : previous));
      if (settled(result)) void refresh();
    });
  };

  const busy = phase === 'saving' || phase === 'deleting';
  // A refusal of the delete of the open dialog. It shows in the dialog, which stays.
  const problem = removing.sent !== null && phase === 'idle' && state.problem?.op === 'delete' ? state.problem : null;
  const refusal =
    problem === null ? null : (
      <div role="alert" className="text-sm" data-testid="memory-delete-refused">
        <p>{problemText(problem)}</p>
        {needsSignIn(problem) ? <SignInAgain returnTo={returnTo} newTab /> : null}
        <CorrelationReference id={problem.correlationId} />
      </div>
    );
  // The archive and the access can change when the page renders again. An open draft then stays visible as
  // plain text with no Save and no Delete, so the user can copy it.
  const lock = archived ? 'archived' : view.canEdit ? null : 'owner-only';
  return (
    <div ref={rootRef} tabIndex={-1} className="flex flex-col gap-4 outline-none" data-testid="memory-panel">
      {lock === null ? (
        <div>
          <Button
            ref={newButtonRef}
            disabled={!hydrated || busy}
            data-testid="memory-new"
            onClick={() => {
              leave(() => {
                dispatch({ type: 'opened', target: { kind: 'new' } });
              });
            }}
          >
            {MEMORY_COPY.newFile}
          </Button>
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
          canLoad={canLoad(state)}
          returnTo={returnTo}
          canDelete={removal !== null}
          onType={(text) => {
            dispatch({ type: 'typed', text });
          }}
          onPathType={(next) => {
            dispatch({ type: 'path-typed', path: next });
          }}
          onSave={save}
          onClose={() => {
            leave(() => {
              dispatch({ type: 'closed' });
            });
          }}
          onLoad={() => {
            dispatch({ type: 'load-started', openNumber: state.openNumber });
          }}
          onKeep={() => {
            dispatch({ type: 'kept' });
          }}
          onUse={() => {
            dispatch({ type: 'used' });
          }}
          onDelete={() => {
            deletedRef.current = false;
            setRemoving({ open: true, path: state.path, sent: null });
          }}
        />
      )}
      <MemoryRegions state={state} listFailed={listFailed} />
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
                    leave(() => {
                      dispatch({ type: 'opened', target: { kind: 'file', path: next } });
                    });
                  },
                },
              }
            : {})}
        />
      )}
      <ConfirmDialog
        data-testid="memory-leave-dialog"
        open={leaving}
        onOpenChange={setLeaving}
        title={MEMORY_COPY.leaveTitle}
        description={MEMORY_COPY.confirmDiscard}
        confirmLabel={MEMORY_COPY.discard}
        cancelLabel={MEMORY_COPY.keepEditing}
        onConfirm={() => {
          if (leaveRef.current !== null) leaveRef.current.discard = true;
          setLeaving(false);
        }}
        onCloseAutoFocus={leaveClosed}
      />
      <MemoryDeleteDialog
        open={removing.open}
        onOpenChange={(open) => {
          setRemoving((previous) => ({ ...previous, open }));
        }}
        path={removing.path}
        runActive={view.runActive || state.runActive}
        dirty={isDirty(state)}
        pending={phase === 'deleting'}
        error={refusal}
        onConfirm={remove}
        onCloseAutoFocus={deleteClosed}
      />
    </div>
  );
}
