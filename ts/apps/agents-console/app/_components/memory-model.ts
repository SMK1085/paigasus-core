// SPDX-License-Identifier: Apache-2.0
//
// The model of the memory editor (SMA-799 PR 3, Task 8): pure, with no hooks and no 'use client' marker,
// so a Node test can run it and a client component can use it. This app has no jsdom, so every decision
// of the editor is in `memoryReducer` and `saveRequest`.
//
// THE DRAFT. The draft is the text in the textarea. Only the user changes it (`typed`). An answer, a
// failure and a refresh of the file list never change it. A late answer is dropped when its open number
// is not the number of the open file.
//
// THE PAIR. The file that a write returns holds a content and a version. They are always taken as one
// pair, and only when the content equals the text that was sent. Another writer can land between the put
// and the read. Then the save happened, but the version belongs to the text of the other writer. The
// state is `stale`: the draft stays, and `saveRequest` gives null.
//
// NO CHANGE, NO WRITE. `saveRequest` is the only source of a write. It gives null when the draft equals
// the loaded text.
//
// No path and no content leaves this file except in a `MemoryWrite`. Nothing here goes into a URL, a
// history entry or a storage.
import type { MemoryFileView } from '../../lib/operator-view';
import type { MemoryDeleteResult, MemoryFailure, MemoryFileResult, MemoryListResult, MemoryPutResult, MemoryWrite } from '../(console)/orgs/[org]/inboxes/[inbox]/memory-state';

/** The largest text that the editor shows in a textarea. The body of an action limits it (plan D11). */
export const EDITOR_MAX_BYTES = 131_072;

const encoder = new TextEncoder();

/** The length of a text in UTF-8 bytes. */
export function byteLength(text: string): number {
  return encoder.encode(text).length;
}

export type ViewOnlyReason = 'carriage-return' | 'too-large';

/**
 * Why the editor does not edit a file. A textarea changes CR and CRLF to LF, so a text with a CR is view
 * only (D9). A text over EDITOR_MAX_BYTES is view only too (D11).
 */
export function viewOnlyReason(content: string): ViewOnlyReason | null {
  if (content.includes('\r')) return 'carriage-return';
  if (byteLength(content) > EDITOR_MAX_BYTES) return 'too-large';
  return null;
}

/** The largest draft that the editor may save: the smaller value of the host limit and the editor limit. */
export function editorLimit(maxFileBytes: number): number {
  return Math.min(maxFileBytes, EDITOR_MAX_BYTES);
}

export type EditorKind = 'closed' | 'file' | 'new';
export type EditorPhase = 'idle' | 'loading' | 'saving' | 'deleting';
/** A result that is true and calm. A failure is a `Problem`. */
export type EditorNotice = 'saved' | 'saved-unopened' | 'saved-equal' | 'unchanged' | 'changed-again' | 'deleted' | 'deleted-text-kept' | 'delete-not-done' | 'saved-unread' | null;

export type Op = 'open' | 'save' | 'delete' | 'compare';
export type ProblemKind = 'conflict' | 'unknown-result' | 'session-ended' | 'not-found' | 'archived' | 'forbidden' | 'unavailable' | 'invalid' | 'limit';

/**
 * A failure. `detail` is the `rule` or the `limit` of the host, from the closed set, or null. No problem
 * holds a path, a content, a version or a message of the host.
 */
export type Problem = { readonly kind: ProblemKind; readonly op: Op; readonly detail: string | null; readonly correlationId: string | null };

/** A write whose answer is not in. A late answer counts while this is the same write. */
export type Inflight = { readonly op: 'save' | 'delete'; readonly writeNumber: number; readonly sent: string | null };

/** The newer file next to the draft, or null when no file exists at the path. */
export type Compare = { readonly newer: MemoryFileView | null };

/** The open file or the new file. */
export type EditorState = {
  readonly kind: EditorKind;
  readonly path: string;
  /** The loaded text. Empty for a new file. */
  readonly base: string;
  /** The loaded version. Null for a new file. */
  readonly version: string | null;
  readonly draft: string;
  readonly phase: EditorPhase;
  /** Each open has a number. An answer for another number is dropped. */
  readonly openNumber: number;
  /** The write that has no answer yet. Null when no write is open. */
  readonly inflight: Inflight | null;
  /**
   * The draft at the moment the user confirmed a delete. It lives until the delete flow ends, also through
   * an unknown result, so text typed after the confirmation is never lost when the file turns out deleted.
   */
  readonly deleteSent: string | null;
  readonly notice: EditorNotice;
  /** The failure of the last write or open. The draft stays in every failure. */
  readonly problem: Problem | null;
  /** The failure of a read that the user asked for after a conflict or a lost answer. It never replaces `problem`. */
  readonly readProblem: Problem | null;
  /** A read for the comparison runs now. */
  readonly reading: boolean;
  readonly compare: Compare | null;
  /** Whether the host said that a run of the inbox is active, when the file loaded. */
  readonly runActive: boolean;
  /** The saved file has no known version for this draft. No save goes out until the user chooses. */
  readonly stale: boolean;
  /** Why the loaded text is not edited, or null. The draft of a user is always editable. */
  readonly viewOnly: ViewOnlyReason | null;
};

export const CLOSED_EDITOR: EditorState = {
  kind: 'closed',
  path: '',
  base: '',
  version: null,
  draft: '',
  phase: 'idle',
  openNumber: 0,
  inflight: null,
  deleteSent: null,
  notice: null,
  problem: null,
  readProblem: null,
  reading: false,
  compare: null,
  runActive: false,
  stale: false,
  viewOnly: null,
};

export type WriteAnswer = { readonly kind: 'write'; readonly writeNumber: number; readonly result: MemoryPutResult };
export type DeleteAnswer = { readonly kind: 'delete'; readonly writeNumber: number; readonly result: MemoryDeleteResult };

export type EditorEvent =
  | { readonly type: 'opened'; readonly target: { readonly kind: 'file'; readonly path: string } | { readonly kind: 'new' } }
  | { readonly type: 'typed'; readonly text: string }
  | { readonly type: 'path-typed'; readonly path: string }
  | { readonly type: 'sent'; readonly openNumber: number; readonly writeNumber: number; readonly content: string }
  | { readonly type: 'delete-sent'; readonly openNumber: number; readonly writeNumber: number }
  /** The write has no answer after 20 seconds. The page says that the result is not known. The answer still counts. */
  | { readonly type: 'slow'; readonly openNumber: number; readonly writeNumber: number }
  | { readonly type: 'load-started'; readonly openNumber: number }
  | {
      readonly type: 'answered';
      readonly openNumber: number;
      readonly answer:
        | { readonly kind: 'read'; readonly result: MemoryFileResult }
        | { readonly kind: 'compare'; readonly result: MemoryFileResult }
        | { readonly kind: 'list'; readonly result: MemoryListResult }
        | WriteAnswer
        | DeleteAnswer;
    }
  /** The user keeps the draft and takes the newer file as the base. Nothing is written. */
  | { readonly type: 'kept' }
  /** The user takes the newer text in place of the draft. Nothing is written. */
  | { readonly type: 'used' }
  | { readonly type: 'closed' };

/** The editor shows a textarea only for a text that it can edit. */
export function isEditable(state: EditorState): boolean {
  if (state.kind === 'new') return true;
  if (state.kind !== 'file' || state.phase === 'loading') return false;
  return (state.version !== null || state.stale) && state.viewOnly === null;
}

/**
 * A save has no answer, or its answer was lost. The sent text can still land, so the draft is not clean,
 * also when the user typed the old text again.
 */
function hasUnresolvedSave(state: EditorState): boolean {
  return state.inflight?.op === 'save' || (state.problem?.kind === 'unknown-result' && state.problem.op === 'save');
}

/** The user has text that is not saved. */
export function isDirty(state: EditorState): boolean {
  if (state.kind === 'new') return state.path !== '' || state.draft !== '';
  // A stale draft is never saved text, also when the user changed it back to the old base.
  if (state.kind === 'file') return isEditable(state) && (state.stale || state.draft !== state.base || hasUnresolvedSave(state));
  return false;
}

const HOLDS_SAVE: readonly ProblemKind[] = ['conflict', 'unknown-result'];

/** A conflict or a lost answer blocks every write until the user has loaded the file and chosen. */
function holdsWrites(state: EditorState): boolean {
  return state.problem !== null && HOLDS_SAVE.includes(state.problem.kind);
}

/** The user may ask for the newer file or the list now. */
export function canLoad(state: EditorState): boolean {
  if (state.kind === 'closed' || state.phase !== 'idle' || state.reading || state.compare !== null) return false;
  return holdsWrites(state) || state.stale;
}

/**
 * The path of a new file is fixed while the state needs it: a write or a read runs, the save happened and
 * the file is not read (stale), or the result is not known. After a conflict the path may change.
 */
export function pathLocked(state: EditorState): boolean {
  return state.phase !== 'idle' || state.reading || state.stale || state.problem?.kind === 'unknown-result';
}

/** A read waits behind a write that has no answer. The server runs actions one after the other. */
export function waitsForWrite(state: EditorState): boolean {
  return state.reading && state.inflight !== null;
}

/** After a lost delete the read is the list. Else it is the file. */
export function loadTarget(state: EditorState): 'file' | 'list' {
  return state.problem?.kind === 'unknown-result' && state.problem.op === 'delete' ? 'list' : 'file';
}

/** The failure as fixed data. */
export function problemOf(failure: MemoryFailure, op: Op): Problem {
  const correlationId = failure.kind === 'unavailable' || failure.kind === 'unknown-result' ? failure.correlationId : null;
  const detail = failure.kind === 'invalid' ? failure.rule : failure.kind === 'limit' ? failure.limit : null;
  return { kind: failure.kind === 'relogin' ? 'session-ended' : failure.kind, op, detail, correlationId };
}

function viewOf(file: MemoryFileView): Pick<EditorState, 'base' | 'version' | 'runActive' | 'viewOnly'> {
  return { base: file.content, version: file.version, runActive: file.runActive, viewOnly: viewOnlyReason(file.content) };
}

const NO_FLOW = { phase: 'idle', inflight: null, deleteSent: null, notice: null, problem: null, readProblem: null, reading: false, compare: null, stale: false } as const;

function opened(state: EditorState, file: MemoryFileView): EditorState {
  return { ...state, ...NO_FLOW, kind: 'file', path: file.path, draft: file.content, ...viewOf(file) };
}

function readAnswered(state: EditorState, result: MemoryFileResult): EditorState {
  if (state.phase !== 'loading') return state;
  if (result.kind === 'ok') return opened(state, result.file);
  return { ...state, phase: 'idle', problem: problemOf(result, 'open') };
}

function writeAnswered(state: EditorState, answer: WriteAnswer): EditorState {
  const inflight = state.inflight;
  if (inflight === null || inflight.op !== 'save' || inflight.writeNumber !== answer.writeNumber) return state;
  const sent = inflight.sent ?? '';
  const result = answer.result;
  const settled: EditorState = { ...state, ...NO_FLOW };
  if (result.kind !== 'saved') {
    // Every failure keeps the draft, the base and the version.
    const problem = problemOf(result, 'save');
    // A conflict of a create has its own text: the page never says that the file was "opened".
    return { ...settled, problem: state.kind === 'new' && problem.kind === 'conflict' ? { ...problem, detail: 'create' } : problem };
  }
  const file = result.file;
  if (file === null) {
    // The write worked and the read after it failed: there is no version.
    if (state.draft === sent) return { ...CLOSED_EDITOR, openNumber: state.openNumber + 1, notice: 'saved-unopened' };
    return { ...settled, notice: 'saved-unread', stale: true };
  }
  if (file.content !== sent) {
    // The save happened. Then another writer changed the file. The draft stays, and no save goes out.
    return { ...settled, notice: 'changed-again', stale: true };
  }
  // The pair is the saved text with its version. Text typed during the write stays in the draft.
  return { ...settled, kind: 'file', path: file.path, notice: 'saved', ...viewOf(file) };
}

/**
 * The file is gone. Text that the user typed after the confirmation stays: it becomes a new file with the
 * old path, and the page says that the file is deleted and the text is not saved.
 */
function afterDelete(state: EditorState, sentDraft: string | null): EditorState {
  const openNumber = state.openNumber + 1;
  if (sentDraft !== null && state.draft !== sentDraft) {
    return { ...CLOSED_EDITOR, kind: 'new', path: state.path, draft: state.draft, openNumber, notice: 'deleted-text-kept' };
  }
  return { ...CLOSED_EDITOR, openNumber, notice: 'deleted' };
}

function deleteAnswered(state: EditorState, answer: DeleteAnswer): EditorState {
  const inflight = state.inflight;
  if (inflight === null || inflight.op !== 'delete' || inflight.writeNumber !== answer.writeNumber) return state;
  if (answer.result.kind === 'deleted') return afterDelete(state, inflight.sent);
  const problem = problemOf(answer.result, 'delete');
  // A lost answer keeps the confirmed draft: the list may still show that the file is gone.
  return { ...state, ...NO_FLOW, problem, deleteSent: problem.kind === 'unknown-result' ? inflight.sent : null };
}

/** The file that the user asked for after a conflict or a lost answer. */
function compareAnswered(state: EditorState, result: MemoryFileResult): EditorState {
  if (!state.reading || state.phase !== 'idle') return state;
  const settled: EditorState = { ...state, reading: false, readProblem: null };
  if (result.kind === 'not-found') return { ...settled, inflight: null, compare: { newer: null } };
  if (result.kind !== 'ok') return { ...settled, readProblem: problemOf(result, 'compare') };
  const file = result.file;
  const unchanged = state.version !== null && file.version === state.version;
  if (unchanged && state.problem?.op !== 'delete') {
    // The file has the version that the user loaded, so the write did not happen. This holds also when
    // the content equals the draft: the user may have typed the old text again. The sent text is not
    // stored, and the write can still land: keep it open, so its late answer counts.
    return { ...settled, ...NO_FLOW, inflight: state.inflight, notice: 'unchanged' };
  }
  if (file.content === state.draft) {
    // The stored text is the draft with a version that is new, or a create. This is a fact of the file, so
    // the page may say that the text is saved. After a delete the same fact means that the file is still
    // there, and the new version is its pair.
    const notice = state.problem?.op === 'delete' ? 'delete-not-done' : 'saved-equal';
    return { ...settled, ...NO_FLOW, kind: 'file', path: file.path, notice, ...viewOf(file) };
  }
  // The late answer of the write is not needed now: the file is newer information.
  return { ...settled, inflight: null, compare: { newer: file } };
}

/** A list without the path confirms that a lost delete worked. */
export function listConfirmsDelete(result: MemoryListResult, path: string): boolean {
  return result.kind === 'ok' && !result.list.files.some((entry) => entry.path === path);
}

/**
 * Two things can confirm one delete: its answer and the list read after a lost answer. The function gives
 * true one time for each write number, so the user gets one message.
 */
export function newDeleteAnnouncer(): (writeNumber: number) => boolean {
  const told = new Set<number>();
  return (writeNumber) => {
    if (told.has(writeNumber)) return false;
    told.add(writeNumber);
    return true;
  };
}

function listAnswered(state: EditorState, result: MemoryListResult): EditorState {
  if (!state.reading || state.phase !== 'idle') return state;
  const settled: EditorState = { ...state, reading: false, readProblem: null };
  if (result.kind !== 'ok') return { ...settled, readProblem: problemOf(result, 'compare') };
  if (!listConfirmsDelete(result, state.path)) return { ...settled, ...NO_FLOW, notice: 'delete-not-done' };
  return afterDelete(state, state.deleteSent);
}

function chose(state: EditorState, take: 'draft' | 'newer'): EditorState {
  const compare = state.compare;
  if (compare === null || state.reading || state.phase !== 'idle') return state;
  // A view-only file would become editable, against D9 and D11. The user may only use the newer text.
  if (take === 'draft' && state.viewOnly !== null) return state;
  const newer = compare.newer;
  const settled: EditorState = { ...state, ...NO_FLOW };
  if (take === 'newer') {
    if (newer === null) return state;
    return { ...settled, kind: 'file', path: newer.path, draft: newer.content, ...viewOf(newer) };
  }
  if (newer === null) {
    // The file does not exist any more. The draft becomes a new file, and Save creates it.
    return { ...settled, kind: 'new', base: '', version: null, runActive: false, viewOnly: null };
  }
  // The draft stays. Its base is the newer file, so the next Save has the newer version.
  return { ...settled, kind: 'file', path: newer.path, runActive: newer.runActive, base: newer.content, version: newer.version, viewOnly: null };
}

export function memoryReducer(state: EditorState, event: EditorEvent): EditorState {
  switch (event.type) {
    case 'opened': {
      if (state.phase === 'saving' || state.phase === 'deleting') return state;
      const openNumber = state.openNumber + 1;
      if (event.target.kind === 'new') return { ...CLOSED_EDITOR, kind: 'new', openNumber };
      return { ...CLOSED_EDITOR, kind: 'file', path: event.target.path, phase: 'loading', openNumber };
    }
    case 'typed': {
      if (state.phase === 'loading' || !isEditable(state)) return state;
      return {
        ...state,
        draft: event.text,
        notice: state.phase === 'saving' || state.stale || state.notice === 'deleted-text-kept' ? state.notice : null,
        problem: editClears(state.problem) ? null : state.problem,
      };
    }
    case 'path-typed': {
      if (state.kind !== 'new' || pathLocked(state)) return state;
      // A new path ends a create conflict and its comparison: the next save creates the new path.
      return {
        ...state,
        path: event.path,
        notice: state.notice === 'deleted-text-kept' ? state.notice : null,
        problem: editClears(state.problem) || state.problem?.kind === 'conflict' ? null : state.problem,
        readProblem: null,
        compare: null,
      };
    }
    case 'sent': {
      if (event.openNumber !== state.openNumber || state.phase !== 'idle' || state.kind === 'closed' || state.reading) return state;
      return { ...state, phase: 'saving', inflight: { op: 'save', writeNumber: event.writeNumber, sent: event.content }, notice: null, problem: null, readProblem: null };
    }
    case 'delete-sent': {
      if (event.openNumber !== state.openNumber || state.phase !== 'idle' || state.kind !== 'file' || state.reading) return state;
      return { ...state, phase: 'deleting', inflight: { op: 'delete', writeNumber: event.writeNumber, sent: state.draft }, deleteSent: state.draft, notice: null, problem: null, readProblem: null };
    }
    case 'slow': {
      const inflight = state.inflight;
      if (event.openNumber !== state.openNumber || inflight === null || inflight.writeNumber !== event.writeNumber) return state;
      if (state.phase !== 'saving' && state.phase !== 'deleting') return state;
      // The page stops waiting, but the write stays open: its late answer still counts.
      return { ...state, phase: 'idle', problem: { kind: 'unknown-result', op: inflight.op, detail: null, correlationId: null } };
    }
    case 'load-started': {
      if (event.openNumber !== state.openNumber || !canLoad(state)) return state;
      return { ...state, reading: true, readProblem: null };
    }
    case 'answered': {
      if (event.openNumber !== state.openNumber) return state;
      const answer = event.answer;
      switch (answer.kind) {
        case 'read':
          return readAnswered(state, answer.result);
        case 'compare':
          return compareAnswered(state, answer.result);
        case 'list':
          return listAnswered(state, answer.result);
        case 'write':
          return writeAnswered(state, answer);
        case 'delete':
          return deleteAnswered(state, answer);
      }
      return state;
    }
    case 'kept':
      return chose(state, 'draft');
    case 'used':
      return chose(state, 'newer');
    case 'closed': {
      if (state.phase === 'saving' || state.phase === 'deleting') return state;
      return { ...CLOSED_EDITOR, openNumber: state.openNumber + 1 };
    }
  }
}

/** Typing fixes a rule or a limit. It does not clear a conflict or a lost answer. */
function editClears(problem: Problem | null): boolean {
  return problem !== null && (problem.kind === 'invalid' || problem.kind === 'limit');
}

/**
 * The only source of a write. Null when nothing may be sent: no editor is open, a read or a write runs,
 * the file is view only or stale, the draft equals the loaded text, the draft is over the limit, or a new
 * file has no path. A new file with an empty text can be saved.
 */
export function saveRequest(state: EditorState, inboxPrn: string, maxFileBytes: number): MemoryWrite | null {
  if (state.phase !== 'idle' || state.stale || state.reading || state.compare !== null || holdsWrites(state)) return null;
  if (byteLength(state.draft) > editorLimit(maxFileBytes)) return null;
  if (state.kind === 'new') {
    if (state.path === '') return null;
    return { inboxPrn, path: state.path, content: state.draft, expected: { kind: 'absent' } };
  }
  if (state.kind === 'file') {
    if (state.version === null || state.viewOnly !== null) return null;
    if (state.draft === state.base) return null;
    return { inboxPrn, path: state.path, content: state.draft, expected: { kind: 'version', version: state.version } };
  }
  return null;
}

/**
 * The only source of a delete. It sends the loaded version. Null while any other flow runs, for a file with
 * no known version, and for a new file. A view-only file can be deleted.
 */
export function deleteRequest(state: EditorState, inboxPrn: string): { readonly inboxPrn: string; readonly path: string; readonly version: string } | null {
  if (state.kind !== 'file' || state.version === null || state.phase !== 'idle' || state.stale) return null;
  if (state.reading || state.compare !== null || holdsWrites(state)) return null;
  return { inboxPrn, path: state.path, version: state.version };
}

export type FocusInput = {
  readonly openNumber: number;
  /** The open number that already had its focus decision. */
  readonly focusedNumber: number;
  readonly kind: EditorKind;
  readonly phase: EditorPhase;
  readonly path: string;
  readonly notice: EditorNotice;
  readonly editable: boolean;
  /** The focus is in a text field of the panel now: the user types. */
  readonly inField: boolean;
};

export type FocusTarget = 'none' | 'skip' | 'list' | 'new-button' | 'path' | 'text' | 'title';

/**
 * Where the focus goes after an open number changed. `none`: nothing to decide yet. `skip`: the decision is
 * made, and the focus stays where it is, because the user types in a field. A path field gets the focus only
 * for a new file that has no path yet, so a kept draft never sends the next keys into the path, and an
 * administrator never sees them there.
 */
export function chooseFocus(input: FocusInput): FocusTarget {
  if (input.openNumber === 0 || input.focusedNumber === input.openNumber) return 'none';
  if (input.kind !== 'closed' && input.phase !== 'idle') return 'none';
  if (input.inField) return 'skip';
  if (input.kind === 'closed') return input.notice === 'deleted' ? 'list' : 'new-button';
  if (input.kind === 'new') return input.path === '' ? 'path' : 'text';
  return input.editable ? 'text' : 'title';
}
