// SPDX-License-Identifier: Apache-2.0
//
// The model of the memory editor (SMA-799 PR 3, Task 8): the size rules, the reducer and the only source
// of a write. This file uses no jsdom, so the decisions are tested here, not in a component.
import { describe, expect, it } from 'vitest';
import {
  byteLength,
  canLoad,
  CLOSED_EDITOR,
  deleteRequest,
  EDITOR_MAX_BYTES,
  editorLimit,
  isDirty,
  loadTarget,
  chooseFocus,
  memoryReducer,
  pathLocked,
  waitsForWrite,
  saveRequest,
  viewOnlyReason,
  type EditorEvent,
  type EditorState,
  listConfirmsDelete,
  newDeleteAnnouncer,
} from '../../app/_components/memory-model';
import type { MemoryFileView } from '../../lib/operator-view';
import type { MemoryDeleteResult } from '../../app/(console)/orgs/[org]/inboxes/[inbox]/memory-state';

const PRN = 'prn:pgs:agents::o:inbox/i';
const LIMIT = 65_536;

const file = (content: string, version = 'v1', path = '/notes/a.md'): MemoryFileView => ({ path, content, version, runActive: false, maxFileBytes: LIMIT });

function run(...events: EditorEvent[]): EditorState {
  return events.reduce(memoryReducer, CLOSED_EDITOR);
}
const open = (path: string): EditorEvent => ({ type: 'opened', target: { kind: 'file', path } });
const read = (openNumber: number, view: MemoryFileView): EditorEvent => ({ type: 'answered', openNumber, answer: { kind: 'read', result: { kind: 'ok', file: view } } });
const wrote = (openNumber: number, view: MemoryFileView | null): EditorEvent => ({ type: 'answered', openNumber, answer: { kind: 'write', writeNumber: 1, result: { kind: 'saved', file: view } } });

/** A file that is open, with its text loaded. */
function loaded(content: string, version = 'v1'): EditorState {
  const state = run(open('/notes/a.md'));
  return memoryReducer(state, read(state.openNumber, file(content, version)));
}
const typed = (state: EditorState, text: string): EditorState => memoryReducer(state, { type: 'typed', text });

describe('byteLength and the limits', () => {
  it('counts UTF-8 bytes of multi-byte text', () => {
    expect(byteLength('')).toBe(0);
    expect(byteLength('abc')).toBe(3);
    expect(byteLength('é')).toBe(2);
    expect(byteLength('€')).toBe(3);
    expect(byteLength('\u{1F600}')).toBe(4);
  });

  it('gives each view-only reason', () => {
    expect(viewOnlyReason('a\nb')).toBeNull();
    expect(viewOnlyReason('a\r\nb')).toBe('carriage-return');
    expect(viewOnlyReason('a\rb')).toBe('carriage-return');
    expect(viewOnlyReason('x'.repeat(EDITOR_MAX_BYTES))).toBeNull();
    expect(viewOnlyReason('x'.repeat(EDITOR_MAX_BYTES + 1))).toBe('too-large');
    expect(viewOnlyReason('\u{1F600}'.repeat(EDITOR_MAX_BYTES / 4 + 1))).toBe('too-large');
  });

  it('takes the smaller value of the host limit and the editor limit', () => {
    expect(editorLimit(65_536)).toBe(65_536);
    expect(editorLimit(1_000_000)).toBe(EDITOR_MAX_BYTES);
    expect(editorLimit(10)).toBe(10);
  });
});

describe('the reducer: open, type, save', () => {
  it('opens a file in the loading phase, then takes the answer as base and draft', () => {
    const loading = run(open('/notes/a.md'));
    expect(loading).toMatchObject({ kind: 'file', phase: 'loading', path: '/notes/a.md', openNumber: 1 });
    const state = memoryReducer(loading, read(1, file('hello', 'v7')));
    expect(state).toMatchObject({ phase: 'idle', base: 'hello', draft: 'hello', version: 'v7' });
  });

  it('opens a new file with no version and an empty draft', () => {
    const state = run({ type: 'opened', target: { kind: 'new' } });
    expect(state).toMatchObject({ kind: 'new', version: null, draft: '', path: '', phase: 'idle' });
  });

  it('drops a late answer of another open', () => {
    const first = run(open('/notes/a.md'));
    const second = memoryReducer(first, open('/notes/b.md'));
    expect(second.openNumber).toBe(2);
    expect(memoryReducer(second, read(1, file('OLD', 'v1', '/notes/a.md')))).toEqual(second);
  });

  it('drops a read answer after the editor closed, and after the file loaded', () => {
    const closed = run(open('/notes/a.md'), { type: 'closed' });
    expect(memoryReducer(closed, read(1, file('x')))).toEqual(closed);
    const state = typed(loaded('base'), 'my text');
    expect(memoryReducer(state, read(state.openNumber, file('again', 'v9')))).toEqual(state);
  });

  it('keeps the draft and shows a notice when a read fails', () => {
    const loading = run(open('/notes/a.md'));
    const state = memoryReducer(loading, { type: 'answered', openNumber: 1, answer: { kind: 'read', result: { kind: 'unavailable', correlationId: null } } });
    expect(state).toMatchObject({ phase: 'idle', problem: { kind: 'unavailable', op: 'open' } });
  });

  it('changes the draft only when the user types', () => {
    expect(typed(loaded('a'), 'ab').draft).toBe('ab');
    expect(memoryReducer(run(open('/notes/a.md')), { type: 'typed', text: 'x' }).draft).toBe('');
  });

  it('a save without an edit sends nothing', () => {
    const state = loaded('hello');
    expect(saveRequest(state, PRN, LIMIT)).toBeNull();
    expect(saveRequest(typed(typed(state, 'hellox'), 'hello'), PRN, LIMIT)).toBeNull();
  });

  it('gives the loaded version for an edit', () => {
    const state = typed(loaded('hello', 'v3'), 'hello!');
    expect(saveRequest(state, PRN, LIMIT)).toEqual({ inboxPrn: PRN, path: '/notes/a.md', content: 'hello!', expected: { kind: 'version', version: 'v3' } });
  });

  it('gives `absent` for a create, also with an empty text, and none without a path', () => {
    const fresh = run({ type: 'opened', target: { kind: 'new' } });
    expect(saveRequest(fresh, PRN, LIMIT)).toBeNull();
    const withPath = memoryReducer(fresh, { type: 'path-typed', path: '/notes/new.md' });
    expect(saveRequest(withPath, PRN, LIMIT)).toEqual({ inboxPrn: PRN, path: '/notes/new.md', content: '', expected: { kind: 'absent' } });
    expect(saveRequest(typed(withPath, 'text'), PRN, LIMIT)?.content).toBe('text');
  });

  it('sends a file at the limit and not one byte over it', () => {
    const base = loaded('a');
    expect(saveRequest(typed(base, 'x'.repeat(LIMIT)), PRN, LIMIT)).not.toBeNull();
    expect(saveRequest(typed(base, 'x'.repeat(LIMIT + 1)), PRN, LIMIT)).toBeNull();
    // A multi-byte character counts by its bytes.
    expect(saveRequest(typed(base, 'é'.repeat(LIMIT / 2 + 1)), PRN, LIMIT)).toBeNull();
    // The editor limit holds even when the host allows more.
    expect(saveRequest(typed(base, 'x'.repeat(EDITOR_MAX_BYTES + 1)), PRN, 1_000_000)).toBeNull();
    expect(saveRequest(typed(base, 'x'.repeat(EDITOR_MAX_BYTES)), PRN, 1_000_000)).not.toBeNull();
  });

  it('gives no request for a view-only file, while a read or a write runs, or with no editor', () => {
    const cr = loaded('a\r\nb');
    expect(saveRequest(typed(cr, 'changed'), PRN, LIMIT)).toBeNull();
    expect(typed(cr, 'changed').draft).toBe('a\r\nb');
    expect(saveRequest(run(open('/notes/a.md')), PRN, LIMIT)).toBeNull();
    const edited = typed(loaded('a'), 'b');
    const saving = memoryReducer(edited, { type: 'sent', openNumber: edited.openNumber, writeNumber: 1, content: 'b' });
    expect(saveRequest(saving, PRN, LIMIT)).toBeNull();
    expect(saveRequest(CLOSED_EDITOR, PRN, LIMIT)).toBeNull();
  });

  it('keeps a first newline, trailing newlines and a multi-byte text in the draft', () => {
    const text = '\n\na é\u{1F600}\n\n';
    expect(typed(loaded('x'), text).draft).toBe(text);
    expect(saveRequest(typed(loaded('x'), text), PRN, LIMIT)?.content).toBe(text);
  });

  it('ignores a second send while a write runs', () => {
    const edited = typed(loaded('a'), 'b');
    const saving = memoryReducer(edited, { type: 'sent', openNumber: edited.openNumber, writeNumber: 1, content: 'b' });
    expect(memoryReducer(saving, { type: 'sent', openNumber: edited.openNumber, writeNumber: 1, content: 'b' })).toEqual(saving);
  });

  it('does not open another file or close while a write runs', () => {
    const edited = typed(loaded('a'), 'b');
    const saving = memoryReducer(edited, { type: 'sent', openNumber: edited.openNumber, writeNumber: 1, content: 'b' });
    expect(memoryReducer(saving, open('/other'))).toEqual(saving);
    expect(memoryReducer(saving, { type: 'closed' })).toEqual(saving);
  });

  it('tells the page when text is unsaved', () => {
    expect(isDirty(loaded('a'))).toBe(false);
    expect(isDirty(typed(loaded('a'), 'b'))).toBe(true);
    expect(isDirty(run({ type: 'opened', target: { kind: 'new' } }))).toBe(false);
    expect(isDirty(memoryReducer(run({ type: 'opened', target: { kind: 'new' } }), { type: 'path-typed', path: '/a' }))).toBe(true);
  });
});

describe('the reducer: the answer of a write', () => {
  const sending = (draft: string, version = 'v1'): EditorState => {
    const edited = typed(loaded('old', version), draft);
    return memoryReducer(edited, { type: 'sent', openNumber: edited.openNumber, writeNumber: 1, content: draft });
  };

  it('takes the returned file as the new pair when its text equals the text that was sent', () => {
    const saving = sending('new text');
    const state = memoryReducer(saving, wrote(saving.openNumber, file('new text', 'v2')));
    expect(state).toMatchObject({ base: 'new text', version: 'v2', draft: 'new text', phase: 'idle', notice: 'saved', stale: false });
    expect(saveRequest(state, PRN, LIMIT)).toBeNull();
  });

  it('keeps text that the user typed while the save ran', () => {
    const saving = sending('new text');
    const more = typed(saving, 'new text, and more');
    const state = memoryReducer(more, wrote(more.openNumber, file('new text', 'v2')));
    expect(state).toMatchObject({ base: 'new text', version: 'v2', draft: 'new text, and more', stale: false });
    expect(saveRequest(state, PRN, LIMIT)).toMatchObject({ content: 'new text, and more', expected: { kind: 'version', version: 'v2' } });
  });

  it('turns a created file into an open file', () => {
    const fresh = memoryReducer(run({ type: 'opened', target: { kind: 'new' } }), { type: 'path-typed', path: '/n.md' });
    const edited = typed(fresh, 'hi');
    const saving = memoryReducer(edited, { type: 'sent', openNumber: edited.openNumber, writeNumber: 1, content: 'hi' });
    const state = memoryReducer(saving, wrote(saving.openNumber, file('hi', 'v1', '/n.md')));
    expect(state).toMatchObject({ kind: 'file', path: '/n.md', version: 'v1', base: 'hi', draft: 'hi' });
  });

  it('keeps the draft and sends no save when the returned text differs (another writer)', () => {
    const saving = sending('my text');
    const state = memoryReducer(saving, wrote(saving.openNumber, file('THEIR TEXT', 'v9')));
    expect(state).toMatchObject({ draft: 'my text', notice: 'changed-again', stale: true, phase: 'idle' });
    expect(state.version).not.toBe('v9');
    expect(state.base).not.toBe('THEIR TEXT');
    expect(saveRequest(state, PRN, LIMIT)).toBeNull();
    expect(saveRequest(typed(state, 'more'), PRN, LIMIT)).toBeNull();
  });

  it('closes when the write worked and the read failed, and the draft is the sent text', () => {
    const saving = sending('x');
    const state = memoryReducer(saving, wrote(saving.openNumber, null));
    expect(state).toMatchObject({ kind: 'closed', notice: 'saved-unopened' });
  });

  it('keeps typed text when the read failed after a write', () => {
    const saving = sending('x');
    const more = typed(saving, 'x and more');
    const state = memoryReducer(more, wrote(more.openNumber, null));
    expect(state).toMatchObject({ kind: 'file', draft: 'x and more', stale: true, notice: 'saved-unread' });
    expect(saveRequest(state, PRN, LIMIT)).toBeNull();
  });

  it('keeps the draft, the base and the version in a failure, and sends nothing by itself', () => {
    const saving = sending('my text', 'v4');
    for (const result of [{ kind: 'conflict' }, { kind: 'forbidden' }, { kind: 'unknown-result', correlationId: null }] as const) {
      const state = memoryReducer(saving, { type: 'answered', openNumber: saving.openNumber, answer: { kind: 'write', writeNumber: 1, result } });
      expect(state).toMatchObject({ draft: 'my text', base: 'old', version: 'v4', phase: 'idle', problem: { kind: result.kind } });
    }
  });

  it('drops a late write answer of another open', () => {
    const saving = sending('mine');
    expect(memoryReducer(saving, wrote(saving.openNumber + 5, file('mine', 'v2')))).toEqual(saving);
  });

  it('keeps the notice of a stale state when the user types, so the disabled Save has a reason', () => {
    const saving = sending('my text');
    const stale = memoryReducer(saving, wrote(saving.openNumber, file('THEIR TEXT', 'v9')));
    const more = typed(stale, 'my text, more');
    expect(more).toMatchObject({ notice: 'changed-again', stale: true, draft: 'my text, more' });
    expect(saveRequest(more, PRN, LIMIT)).toBeNull();
  });

  it('keeps the new path after a failed create and sends the changed path with `absent`', () => {
    const fresh = memoryReducer(run({ type: 'opened', target: { kind: 'new' } }), { type: 'path-typed', path: '/bad' });
    const edited = typed(fresh, 'text');
    const request = saveRequest(edited, PRN, LIMIT);
    expect(request).toMatchObject({ path: '/bad', expected: { kind: 'absent' } });
    const saving = memoryReducer(edited, { type: 'sent', openNumber: edited.openNumber, writeNumber: 1, content: 'text' });
    const failed = memoryReducer(saving, { type: 'answered', openNumber: saving.openNumber, answer: { kind: 'write', writeNumber: 1, result: { kind: 'invalid', rule: 'path-invalid' } } });
    expect(failed).toMatchObject({ kind: 'new', path: '/bad', draft: 'text', phase: 'idle', problem: { kind: 'invalid', detail: 'path-invalid' } });
    const fixed = memoryReducer(failed, { type: 'path-typed', path: '/good.md' });
    expect(saveRequest(fixed, PRN, LIMIT)).toEqual({ inboxPrn: PRN, path: '/good.md', content: 'text', expected: { kind: 'absent' } });
  });

  it('a stale create keeps its path and its notice: the path is locked', () => {
    const fresh = memoryReducer(run({ type: 'opened', target: { kind: 'new' } }), { type: 'path-typed', path: '/n.md' });
    const edited = typed(fresh, 'my text');
    const saving = memoryReducer(edited, { type: 'sent', openNumber: edited.openNumber, writeNumber: 1, content: 'my text' });
    const stale = memoryReducer(saving, wrote(saving.openNumber, file('THEIR TEXT', 'v9', '/n.md')));
    expect(stale).toMatchObject({ notice: 'changed-again', stale: true });
    const moved = memoryReducer(stale, { type: 'path-typed', path: '/m.md' });
    expect(moved).toMatchObject({ notice: 'changed-again', stale: true, path: '/n.md', draft: 'my text' });
    expect(saveRequest(moved, PRN, LIMIT)).toBeNull();
  });

  it('counts a stale draft as unsaved text, also when it equals the old base', () => {
    const saving = (() => {
      const edited = typed(loaded('old'), 'mine');
      return memoryReducer(edited, { type: 'sent', openNumber: edited.openNumber, writeNumber: 1, content: 'mine' });
    })();
    const stale = memoryReducer(saving, wrote(saving.openNumber, file('THEIR TEXT', 'v9')));
    const back = typed(stale, 'old');
    expect(back.draft).toBe(back.base);
    expect(isDirty(back)).toBe(true);
    expect(isDirty(loaded('old'))).toBe(false);
  });
});

describe('an unresolved save keeps the file dirty', () => {
  const restored = (): EditorState => {
    const saving = sendDraft(typed(loaded('old', 'v1'), 'B'), 7);
    return typed(saving, 'old');
  };

  it('a draft that equals the base is dirty while the save has no answer', () => {
    const state = restored();
    expect(state.draft).toBe(state.base);
    expect(isDirty(state)).toBe(true);
  });

  it('the 20 second notice and a returned unknown-result keep it dirty', () => {
    const slow = memoryReducer(restored(), { type: 'slow', openNumber: 1, writeNumber: 7 });
    expect(slow.phase).toBe('idle');
    expect(isDirty(slow)).toBe(true);
    const lost = answerWrite(restored(), { kind: 'unknown-result', correlationId: null }, 7);
    expect(isDirty(lost)).toBe(true);
  });

  it('a clean file with no open write, and a settled save, stay clean', () => {
    expect(isDirty(loaded('old'))).toBe(false);
    const saved = answerWrite(sendDraft(typed(loaded('old', 'v1'), 'B'), 7), { kind: 'saved', file: file('B', 'v2') }, 7);
    expect(isDirty(saved)).toBe(false);
    const lostDelete = memoryReducer(memoryReducer(loaded('old'), { type: 'delete-sent', openNumber: 1, writeNumber: 3 }), DEL(1, { kind: 'unknown-result', correlationId: null }, 3));
    expect(isDirty(lostDelete)).toBe(false);
  });
});

// ---- Task 9: conflict, delete and lost answers ----

const DEL = (openNumber: number, result: MemoryDeleteResult, writeNumber = 1): EditorEvent => ({ type: 'answered', openNumber, answer: { kind: 'delete', writeNumber, result } });
type PutResult = Extract<Extract<EditorEvent, { type: 'answered' }>['answer'], { kind: 'write' }>['result'];
const answerWrite = (state: EditorState, result: PutResult, writeNumber = 1): EditorState =>
  memoryReducer(state, { type: 'answered', openNumber: state.openNumber, answer: { kind: 'write', writeNumber, result } });
const compared = (state: EditorState, view: MemoryFileView | null): EditorState =>
  memoryReducer(state, { type: 'answered', openNumber: state.openNumber, answer: { kind: 'compare', result: view === null ? { kind: 'not-found' } : { kind: 'ok', file: view } } });
const load = (state: EditorState): EditorState => memoryReducer(state, { type: 'load-started', openNumber: state.openNumber });
const sendDraft = (state: EditorState, writeNumber = 1): EditorState => memoryReducer(state, { type: 'sent', openNumber: state.openNumber, writeNumber, content: state.draft });

/** An open file with an edit, after a save that gave a conflict. */
function conflicted(draft = 'my text', version = 'v1'): EditorState {
  return answerWrite(sendDraft(typed(loaded('old', version), draft)), { kind: 'conflict' });
}

describe('a conflict', () => {
  it('a conflict keeps the draft and sends no second write', () => {
    const state = conflicted();
    expect(state).toMatchObject({ draft: 'my text', base: 'old', version: 'v1', phase: 'idle', problem: { kind: 'conflict', op: 'save' } });
    expect(saveRequest(state, PRN, LIMIT)).toBeNull();
    // Typing more does not open the way to a write either.
    expect(saveRequest(typed(state, 'my text, more'), PRN, LIMIT)).toBeNull();
    // Loading the newer file does not write. The comparison also gives no request.
    const comparing = compared(load(state), file('THEIR TEXT', 'v2'));
    expect(comparing.compare).toEqual({ newer: file('THEIR TEXT', 'v2') });
    expect(saveRequest(comparing, PRN, LIMIT)).toBeNull();
    expect(deleteRequest(comparing, PRN)).toBeNull();
  });

  it('load, keep my text, then a save carries the newer version; the draft is unchanged', () => {
    const state = memoryReducer(compared(load(conflicted()), file('THEIR TEXT', 'v2')), { type: 'kept' });
    expect(state).toMatchObject({ draft: 'my text', base: 'THEIR TEXT', version: 'v2', problem: null, compare: null, kind: 'file' });
    expect(saveRequest(state, PRN, LIMIT)).toEqual({ inboxPrn: PRN, path: '/notes/a.md', content: 'my text', expected: { kind: 'version', version: 'v2' } });
  });

  it('use the newer text replaces the draft and writes nothing', () => {
    const state = memoryReducer(compared(load(conflicted()), file('THEIR TEXT', 'v2')), { type: 'used' });
    expect(state).toMatchObject({ draft: 'THEIR TEXT', base: 'THEIR TEXT', version: 'v2', problem: null, compare: null });
    expect(saveRequest(state, PRN, LIMIT)).toBeNull();
  });

  it('a newer text that is view only opens as view only', () => {
    const state = memoryReducer(compared(load(conflicted()), file('a\r\nb', 'v2')), { type: 'used' });
    expect(state).toMatchObject({ draft: 'a\r\nb', viewOnly: 'carriage-return' });
    expect(saveRequest(state, PRN, LIMIT)).toBeNull();
  });

  it('keep my text over a view-only newer text still lets the user save the draft', () => {
    const state = memoryReducer(compared(load(conflicted()), file('a\r\nb', 'v2')), { type: 'kept' });
    expect(saveRequest(state, PRN, LIMIT)).toMatchObject({ content: 'my text', expected: { kind: 'version', version: 'v2' } });
  });

  it('a deleted file: keep my text makes the draft a new file with `absent`', () => {
    const comparing = compared(load(conflicted()), null);
    expect(comparing.compare).toEqual({ newer: null });
    // "Use the newer text" has nothing to use.
    expect(memoryReducer(comparing, { type: 'used' })).toEqual(comparing);
    const state = memoryReducer(comparing, { type: 'kept' });
    expect(state).toMatchObject({ kind: 'new', path: '/notes/a.md', draft: 'my text', version: null });
    expect(saveRequest(state, PRN, LIMIT)).toEqual({ inboxPrn: PRN, path: '/notes/a.md', content: 'my text', expected: { kind: 'absent' } });
  });

  it('a create conflict: the newer text is the file that has the path', () => {
    const fresh = typed(memoryReducer(run({ type: 'opened', target: { kind: 'new' } }), { type: 'path-typed', path: '/n.md' }), 'mine');
    const conflict = answerWrite(sendDraft(fresh), { kind: 'conflict' });
    expect(saveRequest(conflict, PRN, LIMIT)).toBeNull();
    const comparing = compared(load(conflict), file('THEIRS', 'v5', '/n.md'));
    const used = memoryReducer(comparing, { type: 'used' });
    expect(used).toMatchObject({ kind: 'file', path: '/n.md', draft: 'THEIRS', version: 'v5' });
    const kept = memoryReducer(comparing, { type: 'kept' });
    expect(saveRequest(kept, PRN, LIMIT)).toMatchObject({ path: '/n.md', content: 'mine', expected: { kind: 'version', version: 'v5' } });
  });

  it('the sequence: save, conflict, type more, load, keep my text, save, conflict again', () => {
    let state = conflicted();
    state = typed(state, 'my text, more');
    state = memoryReducer(compared(load(state), file('THEIRS', 'v2')), { type: 'kept' });
    expect(state.draft).toBe('my text, more');
    const request = saveRequest(state, PRN, LIMIT);
    expect(request?.expected).toEqual({ kind: 'version', version: 'v2' });
    state = answerWrite(sendDraft(state, 2), { kind: 'conflict' }, 2);
    expect(state).toMatchObject({ draft: 'my text, more', problem: { kind: 'conflict' }, compare: null });
    expect(saveRequest(state, PRN, LIMIT)).toBeNull();
  });

  it('a failed read keeps the conflict and its hold, and the user may ask again', () => {
    const state = memoryReducer(load(conflicted()), { type: 'answered', openNumber: 1, answer: { kind: 'compare', result: { kind: 'unavailable', correlationId: null } } });
    expect(state).toMatchObject({ reading: false, problem: { kind: 'conflict' }, readProblem: { kind: 'unavailable', op: 'compare' } });
    expect(saveRequest(state, PRN, LIMIT)).toBeNull();
    expect(canLoad(state)).toBe(true);
    // A session end during the read does not free the write that the conflict holds.
    const ended = memoryReducer(load(state), { type: 'answered', openNumber: 1, answer: { kind: 'compare', result: { kind: 'relogin' } } });
    expect(ended.readProblem).toMatchObject({ kind: 'session-ended' });
    expect(saveRequest(ended, PRN, LIMIT)).toBeNull();
  });

  it('the newer text equals the draft: the page may say that it is saved', () => {
    const state = compared(load(conflicted('same text')), file('same text', 'v2'));
    expect(state).toMatchObject({ notice: 'saved-equal', problem: null, compare: null, base: 'same text', version: 'v2', draft: 'same text' });
    expect(saveRequest(state, PRN, LIMIT)).toBeNull();
  });

  it('opening B during a comparison drops the answer of A', () => {
    const reading = load(conflicted());
    const b = memoryReducer(reading, open('/notes/b.md'));
    expect(b).toMatchObject({ phase: 'loading', path: '/notes/b.md', reading: false, compare: null, problem: null });
    expect(memoryReducer(b, { type: 'answered', openNumber: reading.openNumber, answer: { kind: 'compare', result: { kind: 'ok', file: file('A NEWER', 'v9') } } })).toEqual(b);
  });

  it('a compare answer needs a read that the user asked for', () => {
    const state = conflicted();
    expect(compared(state, file('x', 'v2'))).toEqual(state);
  });

  it('the changed-again state has the same button and the same two choices', () => {
    const saving = sendDraft(typed(loaded('old'), 'mine'));
    const stale = memoryReducer(saving, wrote(saving.openNumber, file('THEIR TEXT', 'v9')));
    expect(stale).toMatchObject({ notice: 'changed-again', stale: true });
    expect(canLoad(stale)).toBe(true);
    const comparing = compared(load(stale), file('THEIR TEXT', 'v9'));
    const kept = memoryReducer(comparing, { type: 'kept' });
    expect(kept).toMatchObject({ stale: false, notice: null, draft: 'mine', version: 'v9' });
    expect(saveRequest(kept, PRN, LIMIT)).toMatchObject({ content: 'mine', expected: { kind: 'version', version: 'v9' } });
  });
});

describe('a lost answer', () => {
  const unknown = (): EditorState => answerWrite(sendDraft(typed(loaded('old', 'v1'), 'my text')), { kind: 'unknown-result', correlationId: null });

  it('an unknown result keeps the draft and the version, holds the next write and offers the read', () => {
    const state = unknown();
    expect(state).toMatchObject({ draft: 'my text', version: 'v1', problem: { kind: 'unknown-result', op: 'save' } });
    expect(saveRequest(state, PRN, LIMIT)).toBeNull();
    expect(canLoad(state)).toBe(true);
    expect(loadTarget(state)).toBe('file');
  });

  it('save, unknown result, load, equal text: saved; the pair is the new base', () => {
    const state = compared(load(unknown()), file('my text', 'v2'));
    expect(state).toMatchObject({ notice: 'saved-equal', problem: null, base: 'my text', version: 'v2' });
  });

  it('a stored text that differs gives the comparison, never "saved"', () => {
    const state = compared(load(unknown()), file('OTHER', 'v2'));
    expect(state.notice).toBeNull();
    expect(state.compare).toEqual({ newer: file('OTHER', 'v2') });
    expect(state.problem).toMatchObject({ kind: 'unknown-result' });
  });

  it('the file still has the loaded version: the write did not happen, and the page says so', () => {
    const state = compared(load(unknown()), file('old', 'v1'));
    expect(state).toMatchObject({ notice: 'unchanged', problem: null, compare: null, draft: 'my text' });
    expect(state.notice).not.toBe('saved-equal');
    expect(saveRequest(state, PRN, LIMIT)).toMatchObject({ expected: { kind: 'version', version: 'v1' } });
  });

  it('an unknown create with no file: the comparison has no file, and keep my text keeps the create', () => {
    const fresh = typed(memoryReducer(run({ type: 'opened', target: { kind: 'new' } }), { type: 'path-typed', path: '/n.md' }), 'mine');
    const lost = answerWrite(sendDraft(fresh), { kind: 'unknown-result', correlationId: null });
    const comparing = compared(load(lost), null);
    const kept = memoryReducer(comparing, { type: 'kept' });
    expect(saveRequest(kept, PRN, LIMIT)).toMatchObject({ path: '/n.md', expected: { kind: 'absent' } });
  });

  it('a late answer after the 20 second notice still counts', () => {
    const saving = sendDraft(typed(loaded('old', 'v1'), 'my text'), 7);
    const slow = memoryReducer(saving, { type: 'slow', openNumber: saving.openNumber, writeNumber: 7 });
    expect(slow).toMatchObject({ phase: 'idle', problem: { kind: 'unknown-result', op: 'save' } });
    expect(saveRequest(slow, PRN, LIMIT)).toBeNull();
    const late = answerWrite(slow, { kind: 'saved', file: file('my text', 'v2') }, 7);
    expect(late).toMatchObject({ problem: null, notice: 'saved', base: 'my text', version: 'v2' });
  });

  it('a late conflict after the notice gives the conflict', () => {
    const saving = sendDraft(typed(loaded('old', 'v1'), 'my text'), 7);
    const slow = memoryReducer(saving, { type: 'slow', openNumber: saving.openNumber, writeNumber: 7 });
    expect(answerWrite(slow, { kind: 'conflict' }, 7).problem).toMatchObject({ kind: 'conflict' });
  });

  it('a late answer never damages a newer state', () => {
    const saving = sendDraft(typed(loaded('old', 'v1'), 'my text'), 7);
    const slow = memoryReducer(saving, { type: 'slow', openNumber: saving.openNumber, writeNumber: 7 });
    // The user loads the file and keeps the text. The older answer is not needed any more.
    const kept = memoryReducer(compared(load(slow), file('NEWER', 'v3')), { type: 'kept' });
    expect(answerWrite(kept, { kind: 'saved', file: file('my text', 'v2') }, 7)).toEqual(kept);
    // A second write has its own number. The first answer does not touch it.
    const second = sendDraft(kept, 8);
    expect(answerWrite(second, { kind: 'conflict' }, 7)).toEqual(second);
    // An answer of another open is dropped.
    expect(memoryReducer(slow, { type: 'answered', openNumber: slow.openNumber + 4, answer: { kind: 'write', writeNumber: 7, result: { kind: 'saved', file: null } } })).toEqual(slow);
  });

  it('a late answer is dropped once the comparison shows newer information', () => {
    const saving = sendDraft(typed(loaded('old', 'v1'), 'my text'), 7);
    const slow = memoryReducer(saving, { type: 'slow', openNumber: saving.openNumber, writeNumber: 7 });
    for (const newer of [file('NEWER', 'v3'), null]) {
      const comparing = compared(load(slow), newer);
      expect(comparing.compare).not.toBeNull();
      expect(answerWrite(comparing, { kind: 'saved', file: file('my text', 'v2') }, 7)).toEqual(comparing);
    }
  });

  it('a slow event of an old write does nothing', () => {
    const saving = sendDraft(typed(loaded('old', 'v1'), 'my text'), 7);
    expect(memoryReducer(saving, { type: 'slow', openNumber: saving.openNumber, writeNumber: 6 })).toEqual(saving);
    const done = answerWrite(saving, { kind: 'saved', file: file('my text', 'v2') }, 7);
    expect(memoryReducer(done, { type: 'slow', openNumber: done.openNumber, writeNumber: 7 })).toEqual(done);
  });
});

describe('a session end and the other failures', () => {
  it('the session end keeps the draft, the base and the version, and the next save is allowed', () => {
    const state = answerWrite(sendDraft(typed(loaded('old', 'v1'), 'my text')), { kind: 'relogin' });
    expect(state).toMatchObject({ draft: 'my text', base: 'old', version: 'v1', problem: { kind: 'session-ended', op: 'save' } });
    expect(saveRequest(state, PRN, LIMIT)).toEqual({ inboxPrn: PRN, path: '/notes/a.md', content: 'my text', expected: { kind: 'version', version: 'v1' } });
    // After the sign-in in the other tab, the second save works and clears the failure.
    const second = answerWrite(sendDraft(state, 2), { kind: 'saved', file: file('my text', 'v2') }, 2);
    expect(second).toMatchObject({ problem: null, notice: 'saved', version: 'v2' });
  });

  it('the draft stays in each failure, with its rule or limit', () => {
    const cases: [PutResult, object][] = [
      [
        { kind: 'invalid', rule: 'content-nul' },
        { kind: 'invalid', detail: 'content-nul' },
      ],
      [
        { kind: 'invalid', rule: 'path-is-directory' },
        { kind: 'invalid', detail: 'path-is-directory' },
      ],
      [
        { kind: 'limit', limit: 'store-files' },
        { kind: 'limit', detail: 'store-files' },
      ],
      [
        { kind: 'limit', limit: 'file-bytes' },
        { kind: 'limit', detail: 'file-bytes' },
      ],
      [{ kind: 'archived' }, { kind: 'archived' }],
      [{ kind: 'forbidden' }, { kind: 'forbidden' }],
      [{ kind: 'not-found' }, { kind: 'not-found' }],
      [
        { kind: 'unavailable', correlationId: 'c1' },
        { kind: 'unavailable', correlationId: 'c1' },
      ],
    ];
    for (const [result, problem] of cases) {
      const state = answerWrite(sendDraft(typed(loaded('old', 'v1'), 'my text')), result);
      expect(state).toMatchObject({ draft: 'my text', version: 'v1', problem });
      expect(saveRequest(typed(state, 'my text!'), PRN, LIMIT)?.content).toBe('my text!');
    }
  });

  it('typing clears a rule or limit failure, and keeps a conflict', () => {
    const invalid = answerWrite(sendDraft(typed(loaded('old'), 'x')), { kind: 'invalid', rule: 'content-nul' });
    expect(typed(invalid, 'y').problem).toBeNull();
    expect(typed(conflicted(), 'y').problem).toMatchObject({ kind: 'conflict' });
  });
});

describe('delete', () => {
  const deleting = (version = 'v1', writeNumber = 1): EditorState => memoryReducer(loaded('old', version), { type: 'delete-sent', openNumber: 1, writeNumber });

  it('sends the loaded version, and never for a new file, a stale file or while a flow waits', () => {
    expect(deleteRequest(loaded('old', 'v4'), PRN)).toEqual({ inboxPrn: PRN, path: '/notes/a.md', version: 'v4' });
    expect(deleteRequest(run({ type: 'opened', target: { kind: 'new' } }), PRN)).toBeNull();
    expect(deleteRequest(CLOSED_EDITOR, PRN)).toBeNull();
    expect(deleteRequest(conflicted(), PRN)).toBeNull();
    expect(deleteRequest(deleting(), PRN)).toBeNull();
    // A view-only file can be deleted.
    expect(deleteRequest(loaded('a\r\nb'), PRN)).not.toBeNull();
  });

  it('a delete closes the editor and says so', () => {
    const state = memoryReducer(deleting(), DEL(1, { kind: 'deleted' }));
    expect(state).toMatchObject({ kind: 'closed', notice: 'deleted' });
    expect(state.openNumber).toBeGreaterThan(1);
  });

  it('delete, conflict: the file was not deleted, the draft stays, and the read is offered', () => {
    const edited = typed(loaded('old'), 'my edit');
    const state = memoryReducer(memoryReducer(edited, { type: 'delete-sent', openNumber: 1, writeNumber: 1 }), DEL(1, { kind: 'conflict' }));
    expect(state).toMatchObject({ kind: 'file', draft: 'my edit', problem: { kind: 'conflict', op: 'delete' } });
    expect(deleteRequest(state, PRN)).toBeNull();
    expect(canLoad(state)).toBe(true);
    expect(loadTarget(state)).toBe('file');
    // The file is gone: a further delete is not offered. The user can keep the text as a new file.
    const comparing = compared(load(state), null);
    expect(memoryReducer(comparing, { type: 'kept' })).toMatchObject({ kind: 'new', draft: 'my edit' });
  });

  it('delete, unknown result: the read is the list', () => {
    const state = memoryReducer(deleting(), DEL(1, { kind: 'unknown-result', correlationId: null }));
    expect(state).toMatchObject({ problem: { kind: 'unknown-result', op: 'delete' } });
    expect(loadTarget(state)).toBe('list');
    expect(deleteRequest(state, PRN)).toBeNull();
    const listed = (files: string[]) =>
      memoryReducer(load(state), {
        type: 'answered',
        openNumber: state.openNumber,
        answer: { kind: 'list', result: { kind: 'ok', list: { files: files.map((path) => ({ path, sizeBytes: 1 })), canEdit: true, runActive: false, maxFileBytes: LIMIT } } },
      });
    // The path is not in the list: the delete worked.
    expect(listed(['/other.md'])).toMatchObject({ kind: 'closed', notice: 'deleted' });
    // The path is in the list: the delete did not happen. The page says so and the user can try again.
    const still = listed(['/notes/a.md']);
    expect(still).toMatchObject({ kind: 'file', notice: 'delete-not-done', problem: null });
    expect(deleteRequest(still, PRN)).not.toBeNull();
  });

  it('a failed list read keeps the unknown result', () => {
    const state = memoryReducer(deleting(), DEL(1, { kind: 'unknown-result', correlationId: null }));
    const failed = memoryReducer(load(state), { type: 'answered', openNumber: 1, answer: { kind: 'list', result: { kind: 'unavailable', correlationId: null } } });
    expect(failed).toMatchObject({ problem: { kind: 'unknown-result' }, readProblem: { kind: 'unavailable' } });
    expect(canLoad(failed)).toBe(true);
  });

  it('the editor cannot close or open another file while a delete runs, and a late answer of another write is dropped', () => {
    const state = deleting('v1', 3);
    expect(memoryReducer(state, { type: 'closed' })).toEqual(state);
    expect(memoryReducer(state, open('/x'))).toEqual(state);
    expect(memoryReducer(state, DEL(1, { kind: 'deleted' }, 2))).toEqual(state);
  });

  it('a slow delete says that the result is not known, and the late answer still counts', () => {
    const slow = memoryReducer(deleting('v1', 3), { type: 'slow', openNumber: 1, writeNumber: 3 });
    expect(slow.problem).toMatchObject({ kind: 'unknown-result', op: 'delete' });
    expect(memoryReducer(slow, DEL(1, { kind: 'deleted' }, 3))).toMatchObject({ kind: 'closed', notice: 'deleted' });
  });
});

// ---- Task 9 review fixes ----

describe('review fix 1: text typed after a delete is kept', () => {
  const slowDelete = (): EditorState => {
    const sent = memoryReducer(loaded('old'), { type: 'delete-sent', openNumber: 1, writeNumber: 5 });
    return memoryReducer(sent, { type: 'slow', openNumber: 1, writeNumber: 5 });
  };

  it('a late `deleted` keeps text that the user typed after the confirmation, as a new file', () => {
    const state = memoryReducer(typed(slowDelete(), 'new text'), DEL(1, { kind: 'deleted' }, 5));
    expect(state).toMatchObject({ kind: 'new', path: '/notes/a.md', draft: 'new text', version: null, notice: 'deleted-text-kept' });
    expect(saveRequest(state, PRN, LIMIT)).toMatchObject({ content: 'new text', expected: { kind: 'absent' } });
  });

  it('a list without the path keeps the typed text too', () => {
    const state = typed(slowDelete(), 'new text');
    const listed = memoryReducer(load(state), {
      type: 'answered',
      openNumber: 1,
      answer: { kind: 'list', result: { kind: 'ok', list: { files: [], canEdit: true, runActive: false, maxFileBytes: LIMIT } } },
    });
    expect(listed).toMatchObject({ kind: 'new', draft: 'new text', notice: 'deleted-text-kept' });
  });

  it('closes when the draft did not change after the confirmation', () => {
    expect(memoryReducer(slowDelete(), DEL(1, { kind: 'deleted' }, 5))).toMatchObject({ kind: 'closed', notice: 'deleted' });
  });
});

describe('review fix 2: a path edit after a create conflict', () => {
  const createConflict = (): EditorState => {
    const fresh = typed(memoryReducer(run({ type: 'opened', target: { kind: 'new' } }), { type: 'path-typed', path: '/a' }), 'mine');
    return answerWrite(sendDraft(fresh), { kind: 'conflict' });
  };

  it('clears the conflict and the comparison, and the next save is a create of the new path', () => {
    const comparing = compared(load(createConflict()), file('THEIRS', 'v5', '/a'));
    const moved = memoryReducer(comparing, { type: 'path-typed', path: '/b' });
    expect(moved).toMatchObject({ kind: 'new', path: '/b', problem: null, compare: null });
    expect(saveRequest(moved, PRN, LIMIT)).toEqual({ inboxPrn: PRN, path: '/b', content: 'mine', expected: { kind: 'absent' } });
    expect(memoryReducer(moved, { type: 'kept' })).toEqual(moved);
  });

  it('locks the path while a write or a read runs, and when the state is stale or unknown', () => {
    const conflict = createConflict();
    expect(memoryReducer(load(conflict), { type: 'path-typed', path: '/b' }).path).toBe('/a');
    const lost = answerWrite(sendDraft(typed(memoryReducer(run({ type: 'opened', target: { kind: 'new' } }), { type: 'path-typed', path: '/a' }), 'mine')), {
      kind: 'unknown-result',
      correlationId: null,
    });
    expect(memoryReducer(lost, { type: 'path-typed', path: '/b' }).path).toBe('/a');
    const saving = sendDraft(typed(memoryReducer(run({ type: 'opened', target: { kind: 'new' } }), { type: 'path-typed', path: '/a' }), 'mine'));
    expect(memoryReducer(saving, { type: 'path-typed', path: '/b' }).path).toBe('/a');
    const stale = memoryReducer(typed(saving, 'mine, more'), wrote(saving.openNumber, null));
    expect(stale.stale).toBe(true);
    expect(memoryReducer(stale, { type: 'path-typed', path: '/b' }).path).toBe('/a');
    expect(pathLocked(conflict)).toBe(false);
    expect(pathLocked(lost) && pathLocked(stale) && pathLocked(saving)).toBe(true);
  });
});

describe('review fix 3: a view-only file never becomes editable by "Keep my text"', () => {
  it('refuses `kept` for a CR file and for a file over the limit', () => {
    for (const text of ['a\r\nb', 'x'.repeat(EDITOR_MAX_BYTES + 1)]) {
      const edited = loaded(text);
      const sent = memoryReducer(edited, { type: 'delete-sent', openNumber: 1, writeNumber: 1 });
      const conflict = memoryReducer(sent, DEL(1, { kind: 'conflict' }));
      const comparing = compared(load(conflict), file('NEWER', 'v2'));
      expect(memoryReducer(comparing, { type: 'kept' })).toEqual(comparing);
      const none = compared(load(conflict), null);
      expect(memoryReducer(none, { type: 'kept' })).toEqual(none);
      // "Use the newer text" still works for the file that exists.
      expect(memoryReducer(comparing, { type: 'used' })).toMatchObject({ draft: 'NEWER', version: 'v2', viewOnly: null });
    }
  });
});

describe('review fix 5: an unchanged version only proves the state at read time', () => {
  it('a late `saved` still counts, and the user may save again', () => {
    const saving = sendDraft(typed(loaded('old', 'v1'), 'my text'), 7);
    const slow = memoryReducer(saving, { type: 'slow', openNumber: saving.openNumber, writeNumber: 7 });
    const unchanged = compared(load(slow), file('old', 'v1'));
    expect(unchanged).toMatchObject({ notice: 'unchanged', problem: null });
    expect(answerWrite(unchanged, { kind: 'saved', file: file('my text', 'v2') }, 7)).toMatchObject({ notice: 'saved', base: 'my text', version: 'v2' });
    // A second save has its own number: the first answer does not touch it.
    const again = sendDraft(unchanged, 8);
    expect(again.phase).toBe('saving');
    expect(answerWrite(again, { kind: 'conflict' }, 7)).toEqual(again);
  });
});

describe('an unchanged version after the user restored the old text', () => {
  const lostAfterRestore = (): EditorState => {
    const saving = sendDraft(typed(loaded('old', 'v1'), 'B'), 7);
    return answerWrite(typed(saving, 'old'), { kind: 'unknown-result', correlationId: null }, 7);
  };

  it('claims only the state at read time, and a late saved still counts', () => {
    const saving = typed(sendDraft(typed(loaded('old', 'v1'), 'B'), 7), 'old');
    const slow = memoryReducer(saving, { type: 'slow', openNumber: saving.openNumber, writeNumber: 7 });
    const state = compared(load(slow), file('old', 'v1'));
    expect(state).toMatchObject({ notice: 'unchanged', problem: null, draft: 'old', inflight: { writeNumber: 7 } });
    expect(isDirty(state)).toBe(true);
    expect(answerWrite(state, { kind: 'saved', file: file('B', 'v2') }, 7)).toMatchObject({ notice: 'saved', base: 'B', version: 'v2', draft: 'old' });
  });

  it('keeps saved-equal for an equal text with a new version', () => {
    const state = compared(load(lostAfterRestore()), file('old', 'v2'));
    expect(state).toMatchObject({ notice: 'saved-equal', version: 'v2' });
  });

  it('a lost create whose file equals the draft is still saved-equal', () => {
    const fresh = typed(memoryReducer(run({ type: 'opened', target: { kind: 'new' } }), { type: 'path-typed', path: '/n.md' }), 'mine');
    const lost = answerWrite(sendDraft(fresh, 7), { kind: 'unknown-result', correlationId: null }, 7);
    expect(compared(load(lost), file('mine', 'v1', '/n.md')).notice).toBe('saved-equal');
  });
});

describe('review fix 9: a read behind an open write', () => {
  it('is known to the state: reading and a write that is open', () => {
    const saving = sendDraft(typed(loaded('old', 'v1'), 'my text'), 7);
    const slow = memoryReducer(saving, { type: 'slow', openNumber: saving.openNumber, writeNumber: 7 });
    const reading = load(slow);
    expect(reading).toMatchObject({ reading: true, inflight: { writeNumber: 7 } });
    expect(waitsForWrite(reading)).toBe(true);
    expect(waitsForWrite(slow)).toBe(false);
    expect(waitsForWrite(compared(reading, file('x', 'v3')))).toBe(false);
  });
});

describe('lost access during a comparison', () => {
  it('a forbidden read keeps the draft, the hold and the conflict', () => {
    const state = memoryReducer(load(conflicted()), { type: 'answered', openNumber: 1, answer: { kind: 'compare', result: { kind: 'forbidden' } } });
    expect(state).toMatchObject({ draft: 'my text', problem: { kind: 'conflict' }, readProblem: { kind: 'forbidden', op: 'compare' } });
    expect(saveRequest(state, PRN, LIMIT)).toBeNull();
  });
  it('delete during a comparison is not offered', () => {
    expect(deleteRequest(compared(load(conflicted()), file('x', 'v2')), PRN)).toBeNull();
  });
});

// ---- Task 9 second review: text typed during a delete ----

describe('delete: the draft that the user confirmed lives until the flow ends', () => {
  const confirmed = (): EditorState => memoryReducer(loaded('old'), { type: 'delete-sent', openNumber: 1, writeNumber: 5 });
  const listWithout = (state: EditorState): EditorState =>
    memoryReducer(load(state), {
      type: 'answered',
      openNumber: state.openNumber,
      answer: { kind: 'list', result: { kind: 'ok', list: { files: [], canEdit: true, runActive: false, maxFileBytes: LIMIT } } },
    });
  const lost = (state: EditorState, writeNumber = 5): EditorState => memoryReducer(state, DEL(state.openNumber, { kind: 'unknown-result', correlationId: null }, writeNumber));

  it('text typed AFTER the throw is kept when the list has no path', () => {
    const state = listWithout(typed(lost(confirmed()), 'typed after'));
    expect(state).toMatchObject({ kind: 'new', path: '/notes/a.md', draft: 'typed after', notice: 'deleted-text-kept' });
  });

  it('text typed BEFORE the throw is kept too', () => {
    const state = listWithout(lost(typed(confirmed(), 'typed before')));
    expect(state).toMatchObject({ kind: 'new', draft: 'typed before', notice: 'deleted-text-kept' });
  });

  it('with no typed text the editor closes', () => {
    expect(listWithout(lost(confirmed()))).toMatchObject({ kind: 'closed', notice: 'deleted' });
  });

  it('the 20 s notice, then a late unknown-result: typed text is kept, before or after the notice', () => {
    const slow = (state: EditorState): EditorState => memoryReducer(state, { type: 'slow', openNumber: 1, writeNumber: 5 });
    const before = listWithout(lost(slow(typed(confirmed(), 'before notice'))));
    expect(before).toMatchObject({ kind: 'new', draft: 'before notice' });
    const after = listWithout(lost(typed(slow(confirmed()), 'after notice')));
    expect(after).toMatchObject({ kind: 'new', draft: 'after notice' });
    expect(listWithout(lost(slow(confirmed())))).toMatchObject({ kind: 'closed' });
  });

  it('a refused delete, or a path still in the list, ends the flow', () => {
    const refused = memoryReducer(confirmed(), DEL(1, { kind: 'forbidden' }, 5));
    expect(refused.problem?.kind).toBe('forbidden');
    expect(refused.deleteSent).toBeNull();
    const lostFlow = lost(confirmed());
    const stillListed = memoryReducer(load(lostFlow), {
      type: 'answered',
      openNumber: lostFlow.openNumber,
      answer: { kind: 'list', result: { kind: 'ok', list: { files: [{ path: lostFlow.path, sizeBytes: 3 }], canEdit: true, runActive: false, maxFileBytes: LIMIT } } },
    });
    expect(stillListed.notice).toBe('delete-not-done');
    expect(stillListed.deleteSent).toBeNull();
    // A later `deleted` of nothing is dropped, and a later list does not close the editor on old text.
    const typedLater = typed(refused, 'x');
    expect(typedLater.kind).toBe('file');
  });

  it('the notice stays while the user types, until the text is saved or discarded', () => {
    const kept = listWithout(typed(lost(confirmed()), 'text'));
    expect(typed(kept, 'text, more').notice).toBe('deleted-text-kept');
    expect(memoryReducer(typed(kept, 'x'), { type: 'path-typed', path: '/other.md' }).notice).toBe('deleted-text-kept');
    const saved = answerWrite(sendDraft(typed(kept, 'x'), 9), { kind: 'saved', file: file('x', 'v1', '/notes/a.md') }, 9);
    expect(saved.notice).toBe('saved');
    expect(memoryReducer(kept, { type: 'closed' }).notice).toBeNull();
  });
});

describe('the focus target is a pure choice', () => {
  const base = { openNumber: 3, focusedNumber: 2, kind: 'new', phase: 'idle', path: '/notes/a.md', notice: 'deleted-text-kept', editable: true, inField: false } as const;

  it('never takes the focus from a text field, and marks the open as handled', () => {
    expect(chooseFocus({ ...base, inField: true })).toBe('skip');
  });

  it('focuses the text, never the path, for a kept draft whose focus is gone', () => {
    expect(chooseFocus(base)).toBe('text');
  });

  it('focuses the path of a fresh new file, the text of an open file, the title of a view-only file', () => {
    expect(chooseFocus({ ...base, path: '', notice: null })).toBe('path');
    expect(chooseFocus({ ...base, kind: 'file', notice: null })).toBe('text');
    expect(chooseFocus({ ...base, kind: 'file', notice: null, editable: false })).toBe('title');
  });

  it('closed: the list after a delete, else the New file button', () => {
    expect(chooseFocus({ ...base, kind: 'closed', notice: 'deleted', inField: false })).toBe('list');
    expect(chooseFocus({ ...base, kind: 'closed', notice: null })).toBe('new-button');
  });

  it('does nothing for an open that is handled or while a read or a write runs', () => {
    expect(chooseFocus({ ...base, focusedNumber: 3 })).toBe('none');
    expect(chooseFocus({ ...base, openNumber: 0, focusedNumber: 0 })).toBe('none');
    expect(chooseFocus({ ...base, kind: 'file', phase: 'loading' })).toBe('none');
  });
});

describe('the decisions on a lost write (follow-up sweep)', () => {
  it('a returned unknown-result leaves no open write: a late answer of that number cannot count', () => {
    const lost = answerWrite(sendDraft(typed(loaded('old', 'v1'), 'B'), 7), { kind: 'unknown-result', correlationId: null }, 7);
    expect(lost.inflight).toBeNull();
    const unchanged = compared(load(lost), file('old', 'v1'));
    expect(unchanged).toMatchObject({ notice: 'unchanged', problem: null, inflight: null });
    // The action returned, so no answer for write 7 can come. A stray one changes nothing.
    expect(answerWrite(unchanged, { kind: 'saved', file: file('B', 'v2') }, 7)).toEqual(unchanged);
  });

  it('a create whose read finds no file drops the open write, and a later create is guarded by `absent`', () => {
    const fresh = typed(memoryReducer(run({ type: 'opened', target: { kind: 'new' } }), { type: 'path-typed', path: '/n.md' }), 'mine');
    const saving = sendDraft(fresh, 7);
    const slow = memoryReducer(saving, { type: 'slow', openNumber: saving.openNumber, writeNumber: 7 });
    const none = compared(load(slow), null);
    expect(none).toMatchObject({ inflight: null, compare: { newer: null } });
    // A write that lands late makes the next create a conflict. It never overwrites, so no text is lost.
    const kept = memoryReducer(none, { type: 'kept' });
    expect(saveRequest(kept, PRN, LIMIT)).toMatchObject({ path: '/n.md', content: 'mine', expected: { kind: 'absent' } });
  });
});

describe('the confirmation of a delete (SMA-1114)', () => {
  const list = (...paths: string[]) => ({ kind: 'ok' as const, list: { files: paths.map((path) => ({ path, sizeBytes: 1 })), canEdit: true, runActive: false, maxFileBytes: 10 } });

  it('a list without the path confirms the delete; a list with it, or a failed read, does not', () => {
    expect(listConfirmsDelete(list('/b'), '/a')).toBe(true);
    expect(listConfirmsDelete(list('/a', '/b'), '/a')).toBe(false);
    expect(listConfirmsDelete({ kind: 'unavailable', correlationId: null }, '/a')).toBe(false);
  });

  it('gives one message for each delete, from the answer or from the list read', () => {
    const first = newDeleteAnnouncer();
    expect([first(1), first(1), first(2), first(1)]).toEqual([true, false, true, false]);
  });
});
