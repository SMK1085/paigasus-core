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
import type { MemoryFileResult, MemoryPutResult, MemoryWrite } from '../(console)/orgs/[org]/inboxes/[inbox]/memory-state';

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
export type EditorPhase = 'idle' | 'loading' | 'saving';
/** The last result for the user. Task 9 adds the states of a conflict and of a lost answer. */
export type EditorNotice = 'saved' | 'saved-unopened' | 'changed-again' | 'not-saved' | 'open-failed' | null;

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
  /** The text of the write that runs now. Null when no write runs. */
  readonly sent: string | null;
  readonly notice: EditorNotice;
  /** Whether the host said that a run of the inbox is active, when the file loaded. */
  readonly runActive: boolean;
  /** The saved file has no known version for this draft. No save goes out until the file is opened again. */
  readonly stale: boolean;
};

export const CLOSED_EDITOR: EditorState = {
  kind: 'closed',
  path: '',
  base: '',
  version: null,
  draft: '',
  phase: 'idle',
  openNumber: 0,
  sent: null,
  notice: null,
  runActive: false,
  stale: false,
};

export type EditorEvent =
  | { readonly type: 'opened'; readonly target: { readonly kind: 'file'; readonly path: string } | { readonly kind: 'new' } }
  | { readonly type: 'typed'; readonly text: string }
  | { readonly type: 'path-typed'; readonly path: string }
  | { readonly type: 'sent'; readonly openNumber: number; readonly content: string }
  | {
      readonly type: 'answered';
      readonly openNumber: number;
      readonly answer: { readonly kind: 'read'; readonly result: MemoryFileResult } | { readonly kind: 'write'; readonly result: MemoryPutResult };
    }
  | { readonly type: 'closed' };

/** The editor shows a textarea only for a text that it can edit. */
export function isEditable(state: EditorState): boolean {
  if (state.kind === 'new') return true;
  if (state.kind !== 'file' || state.phase === 'loading') return false;
  return (state.version !== null || state.stale) && viewOnlyReason(state.base) === null;
}

/** The user has text that is not saved. */
export function isDirty(state: EditorState): boolean {
  if (state.kind === 'new') return state.path !== '' || state.draft !== '';
  // A stale draft is never saved text, also when the user changed it back to the old base.
  if (state.kind === 'file') return isEditable(state) && (state.stale || state.draft !== state.base);
  return false;
}

function opened(state: EditorState, file: MemoryFileView): EditorState {
  return { ...state, kind: 'file', path: file.path, base: file.content, version: file.version, draft: file.content, phase: 'idle', sent: null, notice: null, runActive: file.runActive, stale: false };
}

function readAnswered(state: EditorState, result: MemoryFileResult): EditorState {
  if (state.phase !== 'loading') return state;
  if (result.kind === 'ok') return opened(state, result.file);
  return { ...state, phase: 'idle', notice: 'open-failed' };
}

function writeAnswered(state: EditorState, result: MemoryPutResult): EditorState {
  if (state.phase !== 'saving' || state.sent === null) return state;
  const sent = state.sent;
  if (result.kind !== 'saved') {
    // Every failure keeps the draft, the base and the version. Task 9 gives each failure its own flow.
    return { ...state, phase: 'idle', sent: null, notice: 'not-saved' };
  }
  const file = result.file;
  if (file === null) {
    // The write worked and the read after it failed: there is no version.
    if (state.draft === sent) return { ...CLOSED_EDITOR, openNumber: state.openNumber + 1, notice: 'saved-unopened' };
    return { ...state, phase: 'idle', sent: null, notice: 'saved-unopened', stale: true };
  }
  if (file.content !== sent) {
    // The save happened. Then another writer changed the file. The draft stays, and no save goes out.
    return { ...state, phase: 'idle', sent: null, notice: 'changed-again', stale: true };
  }
  // The pair is the saved text with its version. Text typed during the write stays in the draft.
  return { ...state, kind: 'file', path: file.path, base: file.content, version: file.version, phase: 'idle', sent: null, notice: 'saved', runActive: file.runActive, stale: false };
}

export function memoryReducer(state: EditorState, event: EditorEvent): EditorState {
  switch (event.type) {
    case 'opened': {
      if (state.phase === 'saving') return state;
      const openNumber = state.openNumber + 1;
      if (event.target.kind === 'new') return { ...CLOSED_EDITOR, kind: 'new', openNumber };
      return { ...CLOSED_EDITOR, kind: 'file', path: event.target.path, phase: 'loading', openNumber };
    }
    case 'typed': {
      if (state.phase === 'loading' || !isEditable(state)) return state;
      return { ...state, draft: event.text, notice: state.phase === 'saving' || state.stale ? state.notice : null };
    }
    case 'path-typed': {
      if (state.phase !== 'idle' || state.kind !== 'new') return state;
      return { ...state, path: event.path, notice: state.stale ? state.notice : null };
    }
    case 'sent': {
      if (event.openNumber !== state.openNumber || state.phase !== 'idle' || state.kind === 'closed') return state;
      return { ...state, phase: 'saving', sent: event.content, notice: null };
    }
    case 'answered': {
      if (event.openNumber !== state.openNumber) return state;
      return event.answer.kind === 'read' ? readAnswered(state, event.answer.result) : writeAnswered(state, event.answer.result);
    }
    case 'closed': {
      if (state.phase === 'saving') return state;
      return { ...CLOSED_EDITOR, openNumber: state.openNumber + 1 };
    }
  }
}

/**
 * The only source of a write. Null when nothing may be sent: no editor is open, a read or a write runs,
 * the file is view only or stale, the draft equals the loaded text, the draft is over the limit, or a new
 * file has no path. A new file with an empty text can be saved.
 */
export function saveRequest(state: EditorState, inboxPrn: string, maxFileBytes: number): MemoryWrite | null {
  if (state.phase !== 'idle' || state.stale) return null;
  if (byteLength(state.draft) > editorLimit(maxFileBytes)) return null;
  if (state.kind === 'new') {
    if (state.path === '') return null;
    return { inboxPrn, path: state.path, content: state.draft, expected: { kind: 'absent' } };
  }
  if (state.kind === 'file') {
    if (state.version === null || viewOnlyReason(state.base) !== null) return null;
    if (state.draft === state.base) return null;
    return { inboxPrn, path: state.path, content: state.draft, expected: { kind: 'version', version: state.version } };
  }
  return null;
}
